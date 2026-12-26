//! Protocol 1: gives programs memory, and lets them share it. The root program serves it.
//!
//! `docs/spec/memory-server.md` specifies it.

mod range;

use core::num::{NonZeroU16, NonZeroU64};

pub use range::{
    Access, Address, DeviceAccess, DeviceAddress, DeviceRange, Limit, Pages, Range, SharedAccess,
};

use crate::common::{DESCRIBE, Description};
use crate::error::{Argument, Error, Failure};
use crate::message::{Message, TypedAnswer, TypedRequest};

/// The number of this protocol.
pub const NUMBER: NonZeroU16 = NonZeroU16::new(1).unwrap();

/// The version that this module describes.
pub const VERSION: NonZeroU64 = NonZeroU64::new(3).unwrap();

/// The number of [`Request::Map`].
pub const MAP: u16 = 16;

/// The number of [`Request::Unmap`].
pub const UNMAP: u16 = 17;

/// The number of [`Request::Share`].
pub const SHARE: u16 = 18;

/// The number of [`Request::MapShared`].
pub const MAP_SHARED: u16 = 19;

/// The number of [`Request::Usage`].
pub const USAGE: u16 = 20;

/// The number of [`Request::MapDevice`].
pub const MAP_DEVICE: u16 = 21;

/// The number of [`Request::DevicePages`].
pub const DEVICE_PAGES: u16 = 22;

/// The size of a Page in bytes.
pub const PAGE_SIZE: u64 = 4096;

/// The first address that is free for `map`.
pub const MAP_START: u64 = 0x1_0000;

/// The first address after the part that is free for `map`.
pub const MAP_END: u64 = 0x7000_0000_0000;

/// The lowest address that the server chooses for a range.
pub const CHOICE_START: u64 = 0x2000_0000_0000;

/// The lowest address of the stack. The Page below it stays empty.
pub const STACK_START: u64 = 0x7000_0000_1000;

/// The first address after the stack. `rsp` holds it when a program starts.
pub const STACK_END: u64 = 0x7000_0004_1000;

/// The size of the stack in Pages.
pub const STACK_PAGES: u64 = 64;

/// Where the archive starts in the memory of `init`.
pub const ARCHIVE_START: u64 = 0x7800_0000_0000;

/// How many Pages every program needs for itself, with its stack. They count towards its
/// limit.
pub const PROGRAM_PAGES: u64 = 80;

/// How many Pages count towards the limit for each PageTable.
pub const TABLE_PAGES: u64 = 2;

/// For how many Pages of a range that another program shares [`TABLE_PAGES`] count towards
/// the limit. A part of this number counts like all of it.
pub const SHARED_PAGES_PER_TABLE: u64 = 127;

/// The most Pages that one request can name.
pub const MAX_PAGES: u64 = 256;

/// The most ranges that a program can have, without its stack and the archive.
pub const MAX_RANGES: u64 = 128;

/// The most shares that a program can offer to others at once.
pub const MAX_SHARES: u64 = 128;

/// How many ranges of a program can be shared by other programs.
pub const MAX_BORROWED: u64 = 32;

/// How many ranges of a program can be device memory.
pub const MAX_DEVICE_RANGES: u64 = 64;

/// How many Pages a piece has into which the root program divides device memory. Pieces
/// start at multiples of their size.
pub const PIECE_PAGES: u64 = 256;

/// How many pieces of device memory the root program can keep for all programs together.
pub const MAX_PIECES: u64 = 63;

/// The most Pages that one [`Request::DevicePages`] can name.
pub const MAX_DEVICE_PAGES: u64 = 4;

/// How many ranges of RAM for a device a program can have. If the device is not limited, those
/// that the program has already ended count too.
pub const MAX_DEVICE_PAGES_RANGES: u64 = 63;

/// The first physical address after all that a computer can have.
pub const DEVICE_END: u64 = 1 << 47;

/// Where the bits of the access start in a word that also holds a number of Pages.
const ACCESS_SHIFT: u32 = 32;

/// Puts `pages` + `access` × 2^32 into one word.
pub(crate) const fn join_pages(pages: Pages, access: u64) -> u64 {
    pages.get() | (access << ACCESS_SHIFT)
}

/// Undoes [`join_pages`], without checking the two numbers.
pub(crate) const fn split_pages(word: u64) -> (u64, u64) {
    (word & 0xffff_ffff, word >> ACCESS_SHIFT)
}

/// Which addresses a new range gets.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Place {
    /// The server chooses the address for this many Pages.
    Any(Pages),
    /// Exactly these addresses.
    At(Range),
}

/// Everything that a client can ask.
///
/// The number of a program or a share can be any number here, also one that none can
/// have. The page has no `InvalidArgument` for that: the server looks for the number, and
/// answers `NotFound`.
///
/// # Examples
/// ```
/// use protocol::memory::{Access, Pages, Place, Request};
/// use protocol::{Argument, Error, TypedRequest};
///
/// let place = Place::Any(Pages::new(16).unwrap());
/// let mut message = Request::Map { place, access: Access::ReadWrite }.encode();
/// assert_eq!(message.label, 0x1_0010);
/// assert_eq!(message.words, [0, 16, 3, 0]);
///
/// // Write and Execute together are not allowed.
/// message.words[2] = 7;
/// assert_eq!(
///     Request::decode(&message),
///     Err(Error::InvalidArgument(Argument::Word3)),
/// );
/// ```
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Request {
    /// Asks which version the server speaks.
    Describe,
    /// Makes a new range, whose Pages are full of zeros.
    Map {
        /// Where the range lies, and how large it is.
        place: Place,
        /// What the program may do with it.
        access: Access,
    },
    /// Gives memory back.
    Unmap {
        /// The Pages. Those that are in no range of the program are skipped.
        range: Range,
    },
    /// Allows another program to map some Pages of the caller.
    Share {
        /// The Pages.
        range: Range,
        /// What the other program may do with them.
        access: SharedAccess,
        /// The number of the other program.
        program: u64,
    },
    /// Makes a range out of what another program shares with the caller.
    ///
    /// Only the server knows how many Pages the share has. So decoding checks the address
    /// alone. If the range would end after [`MAP_END`], the server has to answer
    /// `InvalidArgument` with [`Argument::Word2`], after it has checked that the share
    /// exists. [`Range::new`] returns `None` then.
    MapShared {
        /// The number of the share.
        share: u64,
        /// Where the range starts. With `None`, the server chooses the address.
        address: Option<Address>,
    },
    /// Asks how much memory the caller has.
    Usage,
    /// Makes a range out of the memory of a device, which the caller must be allowed to
    /// use.
    ///
    /// Only the number of Pages is checked together with the address in the program. That the
    /// Pages of the device exist is for the server to find out, also beyond [`DEVICE_END`].
    MapDevice {
        /// The physical address of the first Page.
        device: DeviceAddress,
        /// What kind of memory it is.
        access: DeviceAccess,
        /// Where the range lies in the program.
        place: Place,
    },
    /// Makes a new range of RAM that a device can use too, with Read and Write. The caller
    /// must be allowed to have such RAM.
    DevicePages {
        /// Where the range lies in the program, with at most [`MAX_DEVICE_PAGES`] Pages.
        place: Place,
    },
}

/// Reads a range from words 1 and 2. If both are right alone, but the end is too high,
/// that is an error of the address.
fn decode_range(address: u64, pages: u64) -> Result<Range, Error> {
    let address = Address::new(address).ok_or(Error::InvalidArgument(Argument::Word1))?;
    let pages = Pages::new(pages).ok_or(Error::InvalidArgument(Argument::Word2))?;
    Range::new(address, pages).ok_or(Error::InvalidArgument(Argument::Word1))
}

impl TypedRequest for Request {
    type Answer = Answer;

    fn encode(&self) -> Message {
        let (operation, words) = match self {
            Self::Describe => (DESCRIBE, [0; 4]),
            Self::Map { place, access } => {
                let (address, pages) = match place {
                    Place::Any(pages) => (0, *pages),
                    Place::At(range) => (range.address().get(), range.pages()),
                };
                (MAP, [address, pages.get(), access.bits(), 0])
            }
            Self::Unmap { range } => {
                let words = [range.address().get(), range.pages().get(), 0, 0];
                (UNMAP, words)
            }
            Self::Share {
                range,
                access,
                program,
            } => {
                let size = join_pages(range.pages(), access.bits());
                (SHARE, [range.address().get(), size, *program, 0])
            }
            Self::MapShared { share, address } => {
                let address = address.map_or(0, Address::get);
                (MAP_SHARED, [*share, address, 0, 0])
            }
            Self::Usage => (USAGE, [0; 4]),
            Self::MapDevice {
                device,
                access,
                place,
            } => {
                let (address, pages) = match place {
                    Place::Any(pages) => (0, *pages),
                    Place::At(range) => (range.address().get(), range.pages()),
                };
                let size = join_pages(pages, access.number());
                (MAP_DEVICE, [device.get(), size, address, 0])
            }
            Self::DevicePages { place } => {
                let (address, pages) = match place {
                    Place::Any(pages) => (0, *pages),
                    Place::At(range) => (range.address().get(), range.pages()),
                };
                (DEVICE_PAGES, [pages.get(), address, 0, 0])
            }
        };
        Message::request(NUMBER, operation, words)
    }

    fn decode(message: &Message) -> Result<Self, Error> {
        match message.operation(NUMBER)? {
            DESCRIBE => {
                let [] = message.arguments()?;
                Ok(Self::Describe)
            }
            MAP => {
                let [address, pages, access] = message.arguments()?;
                let place = if address == 0 {
                    let pages = Pages::new(pages).ok_or(Error::InvalidArgument(Argument::Word2))?;
                    Place::Any(pages)
                } else {
                    Place::At(decode_range(address, pages)?)
                };
                let access =
                    Access::from_bits(access).ok_or(Error::InvalidArgument(Argument::Word3))?;
                Ok(Self::Map { place, access })
            }
            UNMAP => {
                let [address, pages] = message.arguments()?;
                let range = decode_range(address, pages)?;
                Ok(Self::Unmap { range })
            }
            SHARE => {
                let [address, size, program] = message.arguments()?;
                let (pages, access) = split_pages(size);
                let range = decode_range(address, pages)?;
                let access = SharedAccess::from_bits(access)
                    .ok_or(Error::InvalidArgument(Argument::Word2))?;
                Ok(Self::Share {
                    range,
                    access,
                    program,
                })
            }
            MAP_SHARED => {
                let [share, address] = message.arguments()?;
                let address = match address {
                    0 => None,
                    _ => {
                        Some(Address::new(address).ok_or(Error::InvalidArgument(Argument::Word2))?)
                    }
                };
                Ok(Self::MapShared { share, address })
            }
            USAGE => {
                let [] = message.arguments()?;
                Ok(Self::Usage)
            }
            MAP_DEVICE => {
                let [device, size, address] = message.arguments()?;
                let device =
                    DeviceAddress::new(device).ok_or(Error::InvalidArgument(Argument::Word1))?;
                let (pages, access) = split_pages(size);
                let pages = Pages::new(pages).ok_or(Error::InvalidArgument(Argument::Word2))?;
                let access = DeviceAccess::from_number(access)
                    .ok_or(Error::InvalidArgument(Argument::Word2))?;
                let place = match address {
                    0 => Place::Any(pages),
                    _ => Address::new(address)
                        .and_then(|address| Range::new(address, pages))
                        .map(Place::At)
                        .ok_or(Error::InvalidArgument(Argument::Word3))?,
                };
                Ok(Self::MapDevice {
                    device,
                    access,
                    place,
                })
            }
            DEVICE_PAGES => {
                let [pages, address] = message.arguments()?;
                let pages = Pages::new(pages)
                    .filter(|pages| pages.get() <= MAX_DEVICE_PAGES)
                    .ok_or(Error::InvalidArgument(Argument::Word1))?;
                let place = match address {
                    0 => Place::Any(pages),
                    _ => Address::new(address)
                        .and_then(|address| Range::new(address, pages))
                        .map(Place::At)
                        .ok_or(Error::InvalidArgument(Argument::Word2))?,
                };
                Ok(Self::DevicePages { place })
            }
            _ => Err(Error::UnknownOperation),
        }
    }
}

/// What the server answers on success, with one variant for each [`Request`].
///
/// # Examples
/// ```
/// use protocol::memory::{Access, Address, Answer, Pages, Place, Request};
/// use protocol::{Failure, Message, TypedAnswer};
///
/// let place = Place::Any(Pages::new(16).unwrap());
/// let request = Request::Map { place, access: Access::ReadWrite };
/// let address = Address::new(0x2000_0000_0000).unwrap();
/// let answer = Answer::Map { address };
/// assert_eq!(Answer::decode(&request, &answer.encode()), Ok(answer));
///
/// // Not a multiple of 4,096.
/// let wrong = Message::success([0x2000_0000_0001, 0, 0, 0]);
/// assert_eq!(Answer::decode(&request, &wrong), Err(Failure::Malformed));
/// ```
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Answer {
    /// The server speaks this protocol.
    Describe {
        /// Its version, which is [`VERSION`] for a server built with this module.
        version: NonZeroU64,
    },
    /// The range exists.
    Map {
        /// Where it starts. If the client has named an address, it is that one, and
        /// otherwise it is not below [`CHOICE_START`].
        address: Address,
    },
    /// The Pages are in no range any more.
    Unmap,
    /// The other program can map the Pages.
    Share {
        /// The number of the share.
        share: u64,
    },
    /// The range exists.
    MapShared {
        /// Where it lies, with the size of the share. The address follows the same rules
        /// as that of [`Answer::Map`].
        range: Range,
        /// What the program may do with it.
        access: SharedAccess,
    },
    /// How much memory the program has.
    Usage {
        /// How many Pages count now: at least [`PROGRAM_PAGES`] and at most the limit.
        used: u64,
        /// How many may count.
        limit: Limit,
        /// How many of those in `used` count for programs that it has created.
        given: u64,
    },
    /// The range exists.
    MapDevice {
        /// Where it starts. It follows the same rules as [`Answer::Map`].
        address: Address,
    },
    /// The range exists.
    DevicePages {
        /// Where it starts in the program. It follows the same rules as [`Answer::Map`].
        address: Address,
        /// Where it starts for the device.
        device: DeviceAddress,
    },
}

/// Reads the range of an answer. Returns `None` if the server may not answer with it, to a
/// client that has asked for the address `wanted`, or for any.
fn answered_range(wanted: Option<Address>, address: u64, pages: u64) -> Option<Range> {
    let range = Range::new(Address::new(address)?, Pages::new(pages)?)?;
    let right = match wanted {
        Some(wanted) => range.address() == wanted,
        None => range.address().get() >= CHOICE_START,
    };
    right.then_some(range)
}

/// Reads the address of a new range, for a client that has asked for `place`.
fn answered_address(place: &Place, address: u64) -> Result<Address, Failure> {
    let (wanted, pages) = match place {
        Place::Any(pages) => (None, *pages),
        Place::At(range) => (Some(range.address()), range.pages()),
    };
    // The answer does not repeat the size, but the whole range has to fit.
    let range = answered_range(wanted, address, pages.get()).ok_or(Failure::Malformed)?;
    Ok(range.address())
}

impl TypedAnswer for Answer {
    type Request = Request;

    fn encode(&self) -> Message {
        match self {
            Self::Describe { version } => Description {
                protocol: NUMBER,
                version: *version,
            }
            .encode(),
            Self::Map { address } | Self::MapDevice { address } => {
                Message::success([address.get(), 0, 0, 0])
            }
            Self::DevicePages { address, device } => {
                Message::success([address.get(), device.get(), 0, 0])
            }
            Self::Unmap => Message::success([0; 4]),
            Self::Share { share } => Message::success([*share, 0, 0, 0]),
            Self::MapShared { range, access } => {
                let (address, pages) = (range.address().get(), range.pages().get());
                Message::success([address, pages, access.bits(), 0])
            }
            Self::Usage { used, limit, given } => Message::success([*used, limit.get(), *given, 0]),
        }
    }

    fn decode(request: &Request, message: &Message) -> Result<Self, Failure> {
        match request {
            Request::Describe => {
                let Description { version, .. } = Description::decode(NUMBER, message)?;
                Ok(Self::Describe { version })
            }
            Request::Map { place, .. } => {
                let [address] = message.results()?;
                let address = answered_address(place, address)?;
                Ok(Self::Map { address })
            }
            Request::MapDevice { place, .. } => {
                let [address] = message.results()?;
                let address = answered_address(place, address)?;
                Ok(Self::MapDevice { address })
            }
            Request::DevicePages { place } => {
                let [address, device] = message.results()?;
                let address = answered_address(place, address)?;
                let device = DeviceAddress::new(device).ok_or(Failure::Malformed)?;
                Ok(Self::DevicePages { address, device })
            }
            Request::Unmap { .. } => {
                let [] = message.results()?;
                Ok(Self::Unmap)
            }
            Request::Share { .. } => {
                let [share] = message.results()?;
                Ok(Self::Share { share })
            }
            Request::MapShared {
                address: wanted, ..
            } => {
                let [address, pages, access] = message.results()?;
                let range = answered_range(*wanted, address, pages).ok_or(Failure::Malformed)?;
                let access = SharedAccess::from_bits(access).ok_or(Failure::Malformed)?;
                Ok(Self::MapShared { range, access })
            }
            Request::Usage => {
                let [used, limit, given] = message.results()?;
                let limit = Limit::new(limit).ok_or(Failure::Malformed)?;
                // The program itself always counts too.
                let own = used.checked_sub(given).ok_or(Failure::Malformed)?;
                if own >= PROGRAM_PAGES && used <= limit.get() {
                    Ok(Self::Usage { used, limit, given })
                } else {
                    Err(Failure::Malformed)
                }
            }
        }
    }
}
