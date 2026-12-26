//! How far the driver is with the server `net`, which can end at any moment, and need not be there.

use protocol::network_cards::{Answer, CardNumber, Request};
use protocol::{Error, Failure};

use crate::hardware::Hardware;

/// How long the driver waits before it tries again to connect or to offer its card, in millionths
/// of a second.
const PAUSE: u64 = 1_000_000;

/// What the driver tells the server about the card.
#[derive(Clone, Copy, Debug)]
pub struct Offer {
    /// Its number.
    pub card: CardNumber,
    /// The largest packet.
    pub largest: u64,
    /// Whether the cable is plugged in.
    pub has_cable: bool,
}

/// How far the driver is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Net {
    /// It is not connected.
    Lost {
        /// When it tries again.
        again: u64,
    },
    /// It is connected, but the server does not have the card.
    Refused {
        /// When it offers the card again.
        again: u64,
    },
    /// The server has the card.
    Serving(Serving),
}

/// What the driver knows about a server that has its card.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Serving {
    /// Whether the cable is plugged in, as far as the server knows.
    pub has_cable: bool,
    /// Whether the server has said that there are more packets to send.
    pub has_more: bool,
    /// Whether it has signalled since the last exchange.
    pub has_signalled: bool,
}

impl Net {
    /// Returns when the driver does something by itself.
    pub const fn due(&self) -> Option<u64> {
        match *self {
            Self::Lost { again } | Self::Refused { again } => Some(again),
            Self::Serving(_) => None,
        }
    }

    /// Notes that the server has ended.
    pub fn end(&mut self, hardware: &mut impl Hardware) {
        // The driver can have noticed it before, and waits already.
        if !matches!(self, Self::Lost { .. }) {
            *self = Self::Lost {
                again: hardware.now().saturating_add(PAUSE),
            };
        }
    }

    /// Notes that a request has failed.
    fn fail(&mut self, hardware: &mut impl Hardware, failure: Failure) {
        if failure == Failure::Error(Error::NotFound) {
            // The server runs, but does not have the card.
            *self = Self::Refused {
                again: hardware.now().saturating_add(PAUSE),
            };
        } else {
            // It has ended, or does not follow the protocol. In the second case, a new connection
            // leads to the same one, which must allow that.
            self.end(hardware);
        }
    }

    /// Does what is due: connects, offers the card, and says whether the cable is plugged in.
    pub fn meet(&mut self, hardware: &mut impl Hardware, offer: Offer) {
        if let Self::Lost { again } = *self
            && again <= hardware.now()
        {
            *self = match hardware.connect_net() {
                Ok(()) => Self::Refused { again },
                Err(_) => Self::Lost {
                    again: hardware.now().saturating_add(PAUSE),
                },
            };
        }
        if let Self::Refused { again } = *self
            && again <= hardware.now()
        {
            self.offer(hardware, offer);
        }
        if let Self::Serving(serving) = self
            && serving.has_cable != offer.has_cable
        {
            let has_cable = offer.has_cable;
            match hardware.ask_net(Request::Cable { has_cable }) {
                Ok(_) => serving.has_cable = has_cable,
                Err(failure) => self.fail(hardware, failure),
            }
        }
    }

    /// Offers the card.
    fn offer(&mut self, hardware: &mut impl Hardware, offer: Offer) {
        let Offer {
            card,
            largest,
            has_cable,
        } = offer;
        let request = Request::Arrived {
            card,
            has_cable,
            largest,
        };
        match hardware.ask_net(request) {
            Ok(Answer::Arrived { is_wanted: true }) => {
                *self = Self::Serving(Serving {
                    has_cable,
                    has_more: false,
                    // A signal from before counts too. So the driver asks once in any case.
                    has_signalled: true,
                });
            }
            Ok(Answer::Arrived { is_wanted: false }) => {
                *self = Self::Refused {
                    again: hardware.now().saturating_add(PAUSE),
                };
            }
            Ok(_) => self.fail(hardware, Failure::Malformed),
            Err(Failure::Error(Error::AlreadyExists)) => {
                // It still has the card from an earlier connection, but with what was true then.
                let result = hardware.ask_net(Request::Gone);
                let failure = result.err().unwrap_or(Error::NotFound.into());
                self.fail(hardware, failure);
            }
            Err(failure) => self.fail(hardware, failure),
        }
    }

    /// Hands over packets in both directions, if there is a reason. So many have arrived, and are in
    /// the buffer. There is room for so many to send. Returns how many of those there are in the
    /// buffer now.
    pub fn exchange(&mut self, hardware: &mut impl Hardware, arrived: u64, room: u64) -> u64 {
        let Self::Serving(serving) = self else {
            return 0;
        };
        let can_go_on = serving.has_more && room > 0;
        if arrived == 0 && !serving.has_signalled && !can_go_on {
            return 0;
        }
        match hardware.ask_net(Request::Exchange { arrived, room }) {
            Ok(Answer::Exchange { count, has_more }) if count <= room => {
                serving.has_more = has_more;
                serving.has_signalled = false;
                count
            }
            Ok(_) => {
                self.fail(hardware, Failure::Malformed);
                0
            }
            Err(failure) => {
                self.fail(hardware, failure);
                0
            }
        }
    }

    /// Returns whether the server has said that there are more packets to send.
    pub const fn has_more(&self) -> bool {
        matches!(self, Self::Serving(Serving { has_more: true, .. }))
    }
}
