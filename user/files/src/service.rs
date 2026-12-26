//! The disk behind the server `disk`.

use core::fmt;

use abi::SlotName;
use protocol::disk::{self, Answer, Request};
use protocol::{Error, Failure, Name, programs};
use runtime::calls::SystemCalls;
use runtime::client::Connection;
use runtime::root::{Mapping, Root, RootCalls};

use crate::blocks::{BLOCK, Blocks, Broken, DiskSize, MOST, PLACES};

/// A request that has begun, and has not been finished.
#[derive(Clone, Copy, Debug)]
struct Begun {
    /// What it does.
    kind: Kind,
    /// Whether the server of now knows it. A new one does not know what the old one had begun.
    is_known: bool,
}

/// What a request does.
#[derive(Clone, Copy, Debug)]
enum Kind {
    /// Reads blocks.
    Read {
        /// The first one.
        first: u64,
        /// How many there are.
        count: u64,
    },
    /// Writes blocks.
    Write {
        /// Whether a flush has stored them.
        is_stored: bool,
    },
}

/// Asks the server `disk`. If that ends, this connects to the next one by itself.
///
/// It connects with `connect` and never waits for the service, because `init` could be waiting
/// for an answer of this server, and only `init` can start the next `disk`. Until then, every
/// call fails.
///
/// # A new server between two calls
/// The new one resets the device. Nobody promises that the device still stores what the old
/// server has written, if no [`flush`](Blocks::flush) came after it. So the call that notices the
/// new server fails if a write has begun since the last flush. Otherwise it is asked again
/// at once, and nobody notices.
///
/// What was in progress is lost with the old server. A read begins once more at the new one, when
/// somebody finishes it. A write has failed, unless a flush has stored it before.
pub struct DiskService<C: RootCalls = SystemCalls> {
    /// Finds the server, and maps the buffer.
    root: Root<C>,
    /// The slot for the capability of the server.
    slot: SlotName,
    /// The buffer, if there is a connection.
    buffer: Option<Mapping>,
    /// What the first answer to `size` was. Another disk later is not the same one.
    size: Option<DiskSize>,
    /// Whether something was written since the last flush.
    has_written: bool,
    /// Whether that was lost, and nobody has asked for it yet.
    has_lost: bool,
    /// What has begun at each place.
    places: [Option<Begun>; PLACES],
}

impl<C: RootCalls> fmt::Debug for DiskService<C> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("DiskService")
            .field("slot", &self.slot)
            .field("buffer", &self.buffer)
            .field("size", &self.size)
            .field("has_written", &self.has_written)
            .field("has_lost", &self.has_lost)
            .field("places", &self.places)
            .finish_non_exhaustive()
    }
}

impl<C: RootCalls> DiskService<C> {
    /// `slot` is an empty slot for the capability. The first call connects.
    #[must_use]
    pub const fn new(root: Root<C>, slot: SlotName) -> Self {
        Self {
            root,
            slot,
            buffer: None,
            size: None,
            has_written: false,
            has_lost: false,
            places: [None; PLACES],
        }
    }

    /// Returns what sends the requests.
    const fn connection(&self) -> Connection<C> {
        Connection::with_calls(self.root.calls(), self.slot, None)
    }

    /// Connects to the server that offers the service now, unless there is a connection.
    fn connect(&mut self) -> Result<(), Failure> {
        if self.buffer.is_some() {
            return Ok(());
        }
        // After the end of a server, the slot is empty already.
        { self.root.calls() }.delete(self.slot);
        let name = Name::new(disk::SERVICE).ok_or(Error::NotFound)?;
        let request = programs::Request::Connect { name };
        let root = self.root.connection();
        root.ask_for_capability(&request, self.slot)?;
        let buffer = self.connection().open_buffer(&self.root, disk::NUMBER)?;
        self.buffer = Some(buffer);
        if let Some(size) = self.size {
            let new = self.ask_size();
            if new != Ok(size) {
                self.disconnect();
                return Err(new.err().unwrap_or(Failure::Malformed));
            }
        }
        Ok(())
    }

    /// Gives up the connection.
    fn disconnect(&mut self) {
        { self.root.calls() }.delete(self.slot);
        if let Some(buffer) = self.buffer.take() {
            // It fails only if the server has taken the Pages with it. They are gone then.
            let _ = self.root.unmap(buffer);
        }
        for begun in self.places.iter_mut().flatten() {
            begun.is_known = false;
        }
    }

    /// Asks how large the disk is.
    fn ask_size(&self) -> Result<DiskSize, Failure> {
        match self.connection().ask(&Request::Size)? {
            Answer::Size {
                blocks,
                is_writable,
            } => Ok(DiskSize {
                blocks,
                is_writable,
            }),
            _ => Err(Failure::Malformed),
        }
    }

    /// Does something with a connection. If the server turns out to be gone, it does the same
    /// with the next one, unless something could be lost.
    fn with_server<T>(
        &mut self,
        mut act: impl FnMut(&mut Self) -> Result<T, Failure>,
    ) -> Result<T, Broken> {
        for _ in 0..2 {
            // If something was written, there was a connection. Without it, that can be lost.
            if self.connect().is_err() {
                break;
            }
            match act(self) {
                Err(Failure::Error(Error::Gone)) => self.disconnect(),
                result => return result.map_err(|_| Broken),
            }
            if self.has_written {
                break;
            }
        }
        // The caller hears of it now. What it writes from here on does not depend on the past.
        self.has_lost |= self.has_written;
        self.has_written = false;
        Err(Broken)
    }

    /// Lets the server begin to read at a place.
    fn tell_to_read(&self, place: usize, first: u64, count: u64) -> Result<(), Failure> {
        let place = word(place)?;
        self.tell(&Request::BeginRead {
            first,
            count,
            place,
        })
    }

    /// Notes that the server of now has begun a request.
    fn note(&mut self, place: usize, kind: Kind) {
        if let Some(entry) = self.places.get_mut(place) {
            *entry = Some(Begun {
                kind,
                is_known: true,
            });
        }
    }

    /// Returns whether the server of now has begun the request at a place.
    fn is_known(&self, place: usize) -> bool {
        let begun = self.places.get(place).copied().flatten();
        begun.is_some_and(|begun| begun.is_known)
    }

    /// Sends a request whose answer has no results.
    fn tell(&self, request: &Request) -> Result<(), Failure> {
        // Decoding makes sure that it is the answer to this request.
        self.connection().ask(request).map(drop)
    }
}

/// Returns where a place begins in the buffer.
fn start_of(place: usize) -> Result<u64, Failure> {
    word(place.saturating_mul(MOST).saturating_mul(BLOCK))
}

/// Returns a number for a message.
fn word(number: usize) -> Result<u64, Failure> {
    u64::try_from(number).map_err(|_| Failure::Malformed)
}

impl<C: RootCalls> Blocks for DiskService<C> {
    fn size(&mut self) -> Result<DiskSize, Broken> {
        let size = self.with_server(|this| this.ask_size())?;
        self.size = Some(size);
        Ok(size)
    }

    fn begin_read(&mut self, place: usize, first: u64, count: usize) -> Result<(), Broken> {
        let count = word(count).map_err(|_| Broken)?;
        self.with_server(|this| this.tell_to_read(place, first, count))?;
        self.note(place, Kind::Read { first, count });
        Ok(())
    }

    fn begin_write(&mut self, place: usize, first: u64, bytes: &[u8]) -> Result<(), Broken> {
        self.with_server(|this| {
            let buffer = this.buffer.as_ref().ok_or(Failure::Malformed)?;
            let written = buffer.write(start_of(place)?, bytes);
            written.map_err(|_| Failure::Malformed)?;
            let count = word(bytes.len() / BLOCK)?;
            let place = word(place)?;
            this.tell(&Request::BeginWrite {
                first,
                count,
                place,
            })
        })?;
        self.has_written = true;
        self.note(place, Kind::Write { is_stored: false });
        Ok(())
    }

    fn finish(&mut self, place: usize, bytes: &mut [u8]) -> Result<(), Broken> {
        let entry = self.places.get(place).copied().flatten();
        let result = match entry.ok_or(Broken)?.kind {
            Kind::Read { first, count } => self.with_server(|this| {
                if !this.is_known(place) {
                    this.tell_to_read(place, first, count)?;
                }
                let request = Request::Finish {
                    place: word(place)?,
                };
                this.tell(&request)?;
                let buffer = this.buffer.as_ref().ok_or(Failure::Malformed)?;
                let read = buffer.read(start_of(place)?, bytes);
                read.map_err(|_| Failure::Malformed)
            }),
            Kind::Write { is_stored } => self.with_server(|this| {
                if this.is_known(place) {
                    let request = Request::Finish {
                        place: word(place)?,
                    };
                    this.tell(&request)
                } else if is_stored {
                    Ok(())
                } else {
                    Err(Failure::Error(disk::DISK_FAILED))
                }
            }),
        };
        if let Some(entry) = self.places.get_mut(place) {
            *entry = None;
        }
        result
    }

    fn flush(&mut self) -> Result<(), Broken> {
        self.with_server(|this| this.tell(&Request::Flush))?;
        self.has_written = false;
        for begun in self.places.iter_mut().flatten() {
            if let Kind::Write { is_stored } = &mut begun.kind {
                *is_stored = begun.is_known;
            }
        }
        Ok(())
    }

    fn has_lost(&mut self) -> bool {
        core::mem::take(&mut self.has_lost)
    }
}
