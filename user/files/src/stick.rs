//! The way to the server `stick`: one job after the other, without ever waiting for one.

use alloc::string::String;

use abi::SlotName;
use protocol::files::{
    self, DISK_FAILED, EntryKind, FULL, How, IS_A_FOLDER, Moment, NOT_A_FOLDER, NOT_EMPTY, TOO_FAR,
    Thing,
};
use protocol::stick::{self, Answer, BUFFER_PAGES, DATA, Outcome, Request, SECOND};
use protocol::{Argument, Error, Failure, Name, ProgramNumber, programs};
use runtime::client::Connection;
use runtime::root::{Mapping, Root, RootCalls};

use crate::store::Node;
use crate::usb::{is_same, number_of};
use crate::{PAGE, in_64_bits};

/// Which stick this is. No two sticks have the same one, also after the end of a `stick`, which
/// makes the next one count from 1 again.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct StickId {
    /// How many connections there were before the one at which it was seen, plus 1.
    connection: u64,
    /// Its number there.
    pub(crate) number: u64,
}

/// A stick that is there.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Stick {
    /// Which one.
    pub(crate) id: StickId,
    /// Whether it can be written.
    pub(crate) is_writable: bool,
}

/// What `stick` can be asked to do. All paths begin at the top of the stick, without a `/`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Job {
    /// Looks for what is at a path.
    LookUp {
        /// The path.
        path: String,
    },
    /// Lists what is in a folder.
    List {
        /// The path.
        path: String,
        /// The name behind which it begins, or nothing.
        after: String,
    },
    /// Makes a folder.
    MakeFolder {
        /// The path.
        path: String,
    },
    /// Removes a file or an empty folder.
    Remove {
        /// The path.
        path: String,
        /// Which of the two it is.
        kind: EntryKind,
    },
    /// Gives something another path.
    Rename {
        /// The old path.
        old: String,
        /// The new one.
        new: String,
    },
    /// Reads from a file.
    Read {
        /// The path.
        path: String,
        /// Where to begin.
        position: u64,
        /// How many bytes at most.
        count: usize,
    },
    /// Writes to a file.
    Write {
        /// The path.
        path: String,
        /// Where to begin.
        position: u64,
        /// How many bytes.
        count: usize,
    },
    /// Makes a file, or makes it empty.
    Open {
        /// The path.
        path: String,
        /// What for.
        how: How,
    },
}

impl Job {
    /// Returns the path, and what stands at [`SECOND`].
    fn texts(&self) -> (&str, &str) {
        match self {
            Self::LookUp { path }
            | Self::MakeFolder { path }
            | Self::Remove { path, .. }
            | Self::Read { path, .. }
            | Self::Write { path, .. }
            | Self::Open { path, .. } => (path, ""),
            Self::List { path, after } => (path, after),
            Self::Rename { old, new } => (old, new),
        }
    }

    /// Returns the request for the stick with this number.
    fn request(&self, stick: u64) -> Request {
        let (path, second) = self.texts();
        let (path, second) = (in_64_bits(path.len()), in_64_bits(second.len()));
        match *self {
            Self::LookUp { .. } => Request::LookUp { stick, path },
            Self::List { .. } => Request::List {
                stick,
                path,
                after: second,
            },
            Self::MakeFolder { .. } => Request::MakeFolder { stick, path },
            Self::Remove { kind, .. } => Request::Remove { stick, path, kind },
            Self::Rename { .. } => Request::Rename {
                stick,
                path,
                new: second,
            },
            Self::Read {
                position, count, ..
            } => Request::Read {
                stick,
                path,
                position,
                bytes: in_64_bits(count),
            },
            Self::Write {
                position, count, ..
            } => Request::Write {
                stick,
                path,
                position,
                bytes: in_64_bits(count),
            },
            Self::Open { how, .. } => Request::Open { stick, path, how },
        }
    }
}

/// What a job has found.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Found {
    /// The path as it is written on the stick.
    pub(crate) path: String,
    /// Whether it is a file or a folder.
    pub(crate) kind: EntryKind,
    /// The size of a file, or 0.
    pub(crate) size: u64,
    /// The time of the last change.
    pub(crate) time: u64,
}

/// Returns the time of something on a stick, which has only whole seconds. Later than programs can
/// know counts as 0.
pub(crate) fn whole_seconds(seconds: u64) -> Moment {
    Moment::new(seconds, 0).unwrap_or_default()
}

impl Found {
    /// Returns what the server needs to know about it.
    pub(crate) fn node(&self, stick: StickId) -> Node {
        Node {
            number: number_of(stick.number, &self.path),
            thing: match self.kind {
                EntryKind::File => Thing::File,
                EntryKind::Folder => Thing::Folder,
            },
            size: self.size,
            time: whole_seconds(self.time),
        }
    }
}

/// The result of a job that has worked.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Done {
    /// Of [`Job::LookUp`] and [`Job::Open`].
    Found(Found),
    /// Of all others. What it has read is still in the buffer.
    Values(Outcome),
}

/// A connection to `stick`.
#[derive(Debug)]
struct Server {
    /// Its number as a program.
    number: ProgramNumber,
    /// The buffer.
    buffer: Mapping,
}

/// A job without a result.
#[derive(Debug)]
struct Begun {
    /// At which connection it has begun.
    connection: u64,
    /// Which path it looks for, if it is one of those that find something.
    path: Option<String>,
}

/// Asks the server `stick`. If there is none, or it ends, this looks for the next one each time
/// that somebody needs a stick.
///
/// Nothing here waits: the server answers at once, also while it works.
#[derive(Debug)]
pub(crate) struct StickService<C> {
    /// Finds the server, and maps the buffer.
    root: Root<C>,
    /// The slot for the capability of the server.
    slot: SlotName,
    /// Where the server signals that a job is finished.
    notification: SlotName,
    /// The server, if there is a connection.
    server: Option<Server>,
    /// How many connections there were, with this one.
    connections: u64,
    /// The job in progress.
    begun: Option<Begun>,
}

impl<C: RootCalls> StickService<C> {
    /// `slot` is an empty slot for the capability. Nothing is asked yet.
    pub(crate) const fn new(root: Root<C>, slot: SlotName, notification: SlotName) -> Self {
        Self {
            root,
            slot,
            notification,
            server: None,
            connections: 0,
            begun: None,
        }
    }

    /// Returns the stick that is there now. Connects to the server if necessary.
    pub(crate) fn now(&mut self) -> Option<Stick> {
        // If the server has ended since the last time, there can be a new one.
        for _ in 0..2 {
            self.connect().ok()?;
            match self.ask(&Request::State) {
                Ok(Answer::State { stick: 0, .. }) => return None,
                Ok(Answer::State { stick, is_writable }) => {
                    return Some(Stick {
                        id: StickId {
                            connection: self.connections,
                            number: stick,
                        },
                        is_writable,
                    });
                }
                Err(Failure::Error(Error::Gone)) => {}
                _ => return None,
            }
        }
        None
    }

    /// Returns whether a job has begun whose [`result`](Self::result) nobody has got.
    pub(crate) const fn is_busy(&self) -> bool {
        self.begun.is_some()
    }

    /// Begins a job. `bytes` are those that [`Job::Write`] writes.
    ///
    /// # Errors
    /// [`DISK_FAILED`] if that is not possible, such as when the stick is gone.
    pub(crate) fn begin(&mut self, stick: StickId, job: &Job, bytes: &[u8]) -> Result<(), Error> {
        let server = self.server.as_ref().ok_or(DISK_FAILED)?;
        if stick.connection != self.connections || self.is_busy() {
            return Err(DISK_FAILED);
        }
        let (path, second) = job.texts();
        let finds = matches!(job, Job::LookUp { .. } | Job::Open { .. });
        if path.len() > SECOND || second.len() > SECOND {
            return Err(DISK_FAILED);
        }
        let buffer = &server.buffer;
        let put = |place, bytes| buffer.write(in_64_bits(place), bytes);
        put(0, path.as_bytes()).map_err(|_| DISK_FAILED)?;
        if finds {
            // `written_path` looks for this.
            put(path.len(), &[0]).map_err(|_| DISK_FAILED)?;
        }
        put(SECOND, second.as_bytes()).map_err(|_| DISK_FAILED)?;
        put(DATA, bytes).map_err(|_| DISK_FAILED)?;
        self.ask(&job.request(stick.number))
            .map_err(|_| DISK_FAILED)?;
        self.begun = Some(Begun {
            connection: stick.connection,
            path: finds.then(|| path.into()),
        });
        Ok(())
    }

    /// Returns the result of the job, or `None` as long as it is not finished.
    ///
    /// # Errors
    /// Those of the job. If `stick` ends before, that is [`DISK_FAILED`].
    pub(crate) fn result(&mut self) -> Option<Result<Done, Error>> {
        let begun = self.begun.take()?;
        if self.server.is_none() || begun.connection != self.connections {
            return Some(Err(DISK_FAILED));
        }
        match self.ask(&Request::Result) {
            Ok(Answer::Result(None)) => {
                self.begun = Some(begun);
                None
            }
            Ok(Answer::Result(Some(outcome))) => Some(match begun.path {
                Some(path) => self.found(&path, outcome).map(Done::Found),
                None => Ok(Done::Values(outcome)),
            }),
            Err(Failure::Error(error)) => Some(Err(passable(error))),
            _ => {
                // Nobody knows what this server does.
                self.disconnect();
                Some(Err(DISK_FAILED))
            }
        }
    }

    /// Copies out what the last job has read.
    ///
    /// # Errors
    /// [`DISK_FAILED`] if the server says that there is more than fits.
    pub(crate) fn copy(&self, bytes: &mut [u8]) -> Result<(), Error> {
        let server = self.server.as_ref().ok_or(DISK_FAILED)?;
        let copied = server.buffer.read(in_64_bits(DATA), bytes);
        copied.map_err(|_| DISK_FAILED)
    }

    /// Says that a program has ended. If it is the server, its stick is gone.
    pub(crate) fn hear_of_end(&mut self, ended: ProgramNumber) {
        if self.is_server(ended) {
            self.disconnect();
        }
    }

    /// Returns whether this program is the server to which there is a connection.
    pub(crate) fn is_server(&self, program: ProgramNumber) -> bool {
        let server = self.server.as_ref();
        server.is_some_and(|server| server.number == program)
    }

    /// Understands what a job says that has looked for a path.
    fn found(&self, asked: &str, outcome: Outcome) -> Result<Found, Error> {
        let kind = EntryKind::from_number(outcome.first).ok_or(DISK_FAILED)?;
        Ok(Found {
            path: self.written_path(asked).ok_or(DISK_FAILED)?,
            kind,
            size: match kind {
                EntryKind::File => outcome.second,
                EntryKind::Folder => 0,
            },
            time: outcome.third,
        })
    }

    /// Returns the path at the start of the buffer, up to the first byte 0. The server does not
    /// say how long it is. If it has another length than `asked`, and no 0 follows, the end is
    /// wrong. Then the names are not the same, and this returns `None`.
    fn written_path(&self, asked: &str) -> Option<String> {
        let buffer = &self.server.as_ref()?.buffer;
        let mut bytes = [0; SECOND + 1];
        buffer.read(0, &mut bytes).ok()?;
        let path = bytes.split(|byte| *byte == 0).next()?;
        let path = str::from_utf8(path).ok()?;
        is_same(asked, path).then(|| path.into())
    }

    /// Connects to the server that offers the service now, unless there is a connection.
    fn connect(&mut self) -> Result<(), Failure> {
        if self.server.is_some() {
            return Ok(());
        }
        // After the end of a server, the slot is empty already.
        { self.root.calls() }.delete(self.slot);
        let name = Name::new(stick::SERVICE).ok_or(Error::NotFound)?;
        let request = programs::Request::Connect { name };
        let root = self.root.connection();
        let answer = root.ask_for_capability(&request, self.slot)?;
        let programs::Answer::Connect { server, .. } = answer else {
            return Err(Failure::Malformed);
        };
        // Before the first job. Otherwise nobody would say that its signal does not come any
        // more.
        self.root.watch(server)?;
        let connection = Connection::with_calls(self.root.calls(), self.slot, None);
        let buffer = connection.open_buffer(&self.root, stick::NUMBER)?;
        let has_room = in_64_bits(buffer.size()) >= BUFFER_PAGES.saturating_mul(in_64_bits(PAGE));
        self.server = Some(Server {
            number: server,
            buffer,
        });
        self.connections = self.connections.saturating_add(1);
        let notification = self.notification;
        let listened = self.ask(&Request::Listen { notification });
        if listened.is_err() || !has_room {
            self.disconnect();
            return Err(Failure::Malformed);
        }
        Ok(())
    }

    /// Gives up the connection.
    fn disconnect(&mut self) {
        { self.root.calls() }.delete(self.slot);
        if let Some(server) = self.server.take() {
            // It fails only if the server has taken the Pages with it. They are gone then.
            let _ = self.root.unmap(server.buffer);
        }
    }

    /// Sends a request. If the server is gone, so is the connection.
    fn ask(&mut self, request: &Request) -> Result<Answer, Failure> {
        let connection = Connection::with_calls(self.root.calls(), self.slot, None);
        let result = connection.ask(request);
        if result == Err(Failure::Error(Error::Gone)) {
            self.disconnect();
        }
        result
    }
}

/// Returns the error for the client. Those that no job has mean that something is wrong with the
/// server.
fn passable(error: Error) -> Error {
    match error {
        Error::NotFound
        | Error::NotAllowed
        | Error::AlreadyExists
        | Error::InvalidArgument(Argument::Word2)
        | NOT_A_FOLDER
        | IS_A_FOLDER
        | NOT_EMPTY
        | FULL
        | TOO_FAR => error,
        _ => files::DISK_FAILED,
    }
}
