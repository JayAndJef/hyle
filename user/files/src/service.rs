//! The disk behind the server `disk`.

use core::fmt;

use abi::SlotName;
use protocol::disk::{self, Answer, Request};
use protocol::{Error, Failure, Name, programs};
use runtime::calls::SystemCalls;
use runtime::client::Connection;
use runtime::root::{Mapping, Root, RootCalls};

use crate::blocks::{BLOCK, Blocks, Broken, DiskSize};

/// Asks the server `disk`. If that ends, this connects to the next one by itself.
///
/// It connects with `connect` and never waits for the service, because `init` could be waiting
/// for an answer of this server, and only `init` can start the next `disk`. Until then, every
/// call fails.
///
/// # A new server between two calls
/// The new one resets the device. Nobody promises that the device still stores what the old
/// server has written, if no [`flush`](Blocks::flush) came after it. So the call that notices the
/// new server fails if anything was written since the last flush. Otherwise it is asked again
/// at once, and nobody notices.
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
}

impl<C: RootCalls> fmt::Debug for DiskService<C> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("DiskService")
            .field("slot", &self.slot)
            .field("buffer", &self.buffer)
            .field("size", &self.size)
            .field("has_written", &self.has_written)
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
        mut act: impl FnMut(&Self, &Mapping) -> Result<T, Failure>,
    ) -> Result<T, Broken> {
        for _ in 0..2 {
            // If something was written, there was a connection. Without it, that can be lost.
            if self.connect().is_err() {
                break;
            }
            let Some(buffer) = &self.buffer else {
                break;
            };
            match act(self, buffer) {
                Err(Failure::Error(Error::Gone)) => self.disconnect(),
                result => return result.map_err(|_| Broken),
            }
            if self.has_written {
                break;
            }
        }
        // The caller hears of it now. What it writes from here on does not depend on the past.
        self.has_written = false;
        Err(Broken)
    }

    /// Sends a request whose answer has no results.
    fn tell(&self, request: &Request) -> Result<(), Failure> {
        // Decoding makes sure that it is the answer to this request.
        self.connection().ask(request).map(drop)
    }
}

/// Returns how many blocks these bytes are.
fn count(bytes: &[u8]) -> Result<u64, Broken> {
    u64::try_from(bytes.len() / BLOCK).map_err(|_| Broken)
}

impl<C: RootCalls> Blocks for DiskService<C> {
    fn size(&mut self) -> Result<DiskSize, Broken> {
        let size = self.with_server(|this, _| this.ask_size())?;
        self.size = Some(size);
        Ok(size)
    }

    fn read(&mut self, first: u64, bytes: &mut [u8]) -> Result<(), Broken> {
        let count = count(bytes)?;
        self.with_server(|this, buffer| {
            this.tell(&Request::Read { first, count })?;
            buffer.read(0, bytes).map_err(|_| Failure::Malformed)
        })
    }

    fn write(&mut self, first: u64, bytes: &[u8]) -> Result<(), Broken> {
        let count = count(bytes)?;
        self.with_server(|this, buffer| {
            buffer.write(0, bytes).map_err(|_| Failure::Malformed)?;
            this.tell(&Request::Write { first, count })
        })?;
        self.has_written = true;
        Ok(())
    }

    fn flush(&mut self) -> Result<(), Broken> {
        self.with_server(|this, _| this.tell(&Request::Flush))?;
        self.has_written = false;
        Ok(())
    }
}
