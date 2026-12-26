//! The file server on paper, as `docs/spec/stick.md` describes it.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use abi::SlotName;
use protocol::files::{Create, EntryKind, How};
use protocol::stick::{Answer, BUFFER_PAGES, DATA, END, NUMBER, Outcome, Request, SECOND};
use protocol::{Error, Failure, Message};
use runtime::root::Mapping;

use crate::device::{Cache, MS};
use crate::driver::Handle;
use crate::world::World;

/// The number of the file server.
pub const FILES: u64 = 52;

/// What a job has returned: its three values, and what it has left in the buffer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Done {
    pub values: [u64; 3],
    pub path: String,
    pub data: Vec<u8>,
}

/// What is at a path.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Found {
    pub is_folder: bool,
    pub size: u64,
    pub time: u64,
    /// The path as it is written on the stick.
    pub path: String,
}

/// One entry of a list.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry {
    pub name: String,
    pub is_folder: bool,
    pub size: u64,
    pub time: u64,
}

/// For writing, and makes the file.
pub const NEW: How = How::Write {
    also_read: false,
    append: false,
    create: Create::IfMissing,
    empty: false,
};

/// The same, but it must not exist.
pub const ONLY_NEW: How = How::Write {
    also_read: false,
    append: false,
    create: Create::MustBeNew,
    empty: false,
};

/// Makes a file, or makes it empty.
pub const EMPTY: How = How::Write {
    also_read: false,
    append: false,
    create: Create::IfMissing,
    empty: true,
};

/// For writing to a file that exists.
pub const OLD: How = How::Write {
    also_read: false,
    append: false,
    create: Create::Never,
    empty: false,
};

struct Inner {
    world: World,
    number: u64,
    buffer: Mapping,
    bell: SlotName,
    heard: Cell<u64>,
    /// The number of the stick, for the next jobs.
    stick: Cell<u64>,
    /// The stick itself, to look whether everything is stored.
    handle: RefCell<Option<Handle>>,
}

/// The client. All copies are the same one.
#[derive(Clone)]
pub struct Files(Rc<Inner>);

impl Files {
    /// Connects to the server.
    pub async fn new(world: &World) -> Self {
        Self::with_number(world, FILES).await.unwrap()
    }

    /// Does the same as the program with this number.
    ///
    /// # Errors
    /// Those of the server.
    pub async fn with_number(world: &World, number: u64) -> Result<Self, Failure> {
        let answer = world.ask(number, Request::Buffer).await?;
        let Answer::Buffer(buffer) = answer else {
            panic!("another answer");
        };
        assert_eq!(buffer.pages, BUFFER_PAGES);
        let buffer = world.root(number).map_shared(buffer.number, None).unwrap();
        let bell = world.bell();
        let listen = Request::Listen { notification: bell };
        world.ask(number, listen).await?;
        // "signals it once at the start"
        assert_eq!(world.signals(bell), 1);
        Ok(Self(Rc::new(Inner {
            world: world.clone(),
            number,
            buffer,
            bell,
            heard: Cell::new(1),
            stick: Cell::new(0),
            handle: RefCell::new(None),
        })))
    }

    pub fn world(&self) -> &World {
        &self.0.world
    }

    pub fn number(&self) -> u64 {
        self.0.number
    }

    pub fn buffer(&self) -> &Mapping {
        &self.0.buffer
    }

    /// The number of the stick in the next jobs.
    pub fn stick(&self) -> u64 {
        self.0.stick.get()
    }

    pub fn set_stick(&self, number: u64) {
        self.0.stick.set(number);
    }

    /// Returns the number of the stick, and whether it can be written.
    pub async fn state(&self) -> (u64, bool) {
        match self.0.world.ask(self.0.number, Request::State).await {
            Ok(Answer::State { stick, is_writable }) => (stick, is_writable),
            answer => panic!("{answer:?}"),
        }
    }

    /// Waits until there is a stick, and uses it from now on. Every change is then checked on
    /// `handle`.
    pub async fn find(&self, handle: &Handle) -> bool {
        self.0.handle.replace(Some(handle.clone()));
        let end = self.0.world.now() + 100_000 * MS;
        loop {
            let (stick, is_writable) = self.state().await;
            if stick != 0 {
                self.set_stick(stick);
                return is_writable;
            }
            let lines = self.0.world.lines();
            assert!(self.0.world.now() < end, "no stick: {lines:#?}");
            self.0.world.sleep(10 * MS).await;
        }
    }

    /// Waits until there is no stick.
    pub async fn wait_until_gone(&self) {
        let end = self.0.world.now() + 100_000 * MS;
        while self.state().await.0 != 0 {
            assert!(self.0.world.now() < end, "the stick stays");
            self.0.world.sleep(10 * MS).await;
        }
    }

    /// Puts something into the buffer.
    pub fn put(&self, place: usize, bytes: &[u8]) {
        self.0.buffer.write(place as u64, bytes).unwrap();
    }

    pub fn take(&self, place: usize, count: usize) -> Vec<u8> {
        let mut bytes = vec![0; count];
        self.0.buffer.read(place as u64, &mut bytes).unwrap();
        bytes
    }

    /// Begins a job, and does not wait for its end.
    pub async fn begin(&self, request: Request) -> Result<(), Error> {
        let answer = self.0.world.call_raw(self.0.number, protocol::TypedRequest::encode(&request));
        let answer = answer.await;
        match Error::decode(&answer) {
            Some(error) => Err(error),
            None => {
                assert_eq!(answer, Message::success([0; 4]));
                Ok(())
            }
        }
    }

    /// Asks for the result once.
    pub async fn result(&self) -> Result<Option<Outcome>, Error> {
        match self.0.world.ask(self.0.number, Request::Result).await {
            Ok(Answer::Result(result)) => Ok(result),
            Err(Failure::Error(error)) => Err(error),
            answer => panic!("{answer:?}"),
        }
    }

    /// Waits for the signal, and then fetches the result.
    pub async fn finish(&self) -> Result<Outcome, Error> {
        let world = &self.0.world;
        // "90 seconds" for a job, and a little more for the last order of it.
        let end = world.now() + 100_000 * MS;
        loop {
            let has_heard = || world.signals(self.0.bell) != self.0.heard.get();
            let is_in_time = world.until(Some(end), has_heard).await;
            assert!(is_in_time, "a job without an end: {:#?}", world.lines());
            self.0.heard.set(world.signals(self.0.bell));
            if let Some(outcome) = self.result().await? {
                return Ok(outcome);
            }
        }
    }

    /// Carries out a whole job. The path, the second path and the data go into the buffer.
    pub async fn job(
        &self,
        request: Request,
        path: &str,
        second: &str,
        data: &[u8],
    ) -> Result<Outcome, Error> {
        assert!(path.len() <= SECOND && second.len() <= DATA - SECOND);
        self.put(0, path.as_bytes());
        self.put(SECOND, second.as_bytes());
        self.put(DATA, data);
        self.begin(request).await?;
        // The server has its copy of all this. But the result can be there already.
        if self.0.world.signals(self.0.bell) == self.0.heard.get() {
            self.put(0, &[0xff; 64]);
            self.put(SECOND, &[0xff; 64]);
            if matches!(request, Request::Write { .. }) {
                self.put(DATA, &vec![0xee; data.len()]);
            }
        }
        let result = self.finish().await;
        // "When the answer to a request comes, everything that it has changed is on the stick."
        if let Some(handle) = &*self.0.handle.borrow()
            && result.is_ok()
        {
            let stick = handle.borrow();
            if stick.cache == Cache::Works {
                let unstored = stick.unstored.keys();
                let unstored: Vec<u64> = unstored.copied().collect();
                assert!(unstored.is_empty(), "{request:?} has not stored {unstored:?}");
            }
        }
        result
    }

    fn written_path(&self) -> String {
        let bytes = self.take(0, SECOND + 1);
        let end = bytes.iter().position(|byte| *byte == 0);
        String::from_utf8(bytes[..end.expect("a 0 behind the path")].to_vec()).unwrap()
    }

    fn found(&self, outcome: Outcome) -> Found {
        let is_folder = match outcome.first {
            1 => false,
            2 => true,
            kind => panic!("the kind {kind}"),
        };
        Found {
            is_folder,
            size: outcome.second,
            time: outcome.third,
            path: self.written_path(),
        }
    }

    pub async fn look_up(&self, path: &str) -> Result<Found, Error> {
        let request = Request::LookUp {
            stick: self.stick(),
            path: path.len() as u64,
        };
        let outcome = self.job(request, path, "", &[]).await?;
        Ok(self.found(outcome))
    }

    pub async fn open(&self, path: &str, how: How) -> Result<Found, Error> {
        let request = Request::Open {
            stick: self.stick(),
            path: path.len() as u64,
            how,
        };
        let outcome = self.job(request, path, "", &[]).await?;
        Ok(self.found(outcome))
    }

    /// Returns one piece of a list, and whether more follow.
    pub async fn list_from(&self, path: &str, after: &str) -> Result<(Vec<Entry>, bool), Error> {
        let request = Request::List {
            stick: self.stick(),
            path: path.len() as u64,
            after: after.len() as u64,
        };
        let outcome = self.job(request, path, after, &[]).await?;
        assert!(outcome.first <= 65_536 && outcome.second <= 1);
        assert_eq!(outcome.third, 0);
        let bytes = self.take(DATA, usize::try_from(outcome.first).unwrap());
        let mut rest = &bytes[..];
        let mut entries = Vec::new();
        while !rest.is_empty() {
            let number = |place: usize| u64::from_le_bytes(rest[place..place + 8].try_into().unwrap());
            let is_folder = match rest[16] {
                1 => false,
                2 => true,
                kind => panic!("the kind {kind}"),
            };
            let end = 18 + usize::from(rest[17]);
            entries.push(Entry {
                name: String::from_utf8(rest[18..end].to_vec()).unwrap(),
                is_folder,
                size: number(0),
                time: number(8),
            });
            rest = &rest[end..];
        }
        Ok((entries, outcome.second == 1))
    }

    /// Returns a whole list, and checks its order.
    pub async fn list(&self, path: &str) -> Result<Vec<Entry>, Error> {
        let mut entries: Vec<Entry> = Vec::new();
        loop {
            let after = entries.last().map_or("", |last| &last.name).to_owned();
            let (more, goes_on) = self.list_from(path, &after).await?;
            assert!(!goes_on || !more.is_empty(), "a list that never ends");
            entries.extend(more);
            if !goes_on {
                break;
            }
        }
        let is_sorted = entries.is_sorted_by(|a, b| a.name.as_bytes() < b.name.as_bytes());
        assert!(is_sorted, "{entries:?}");
        Ok(entries)
    }

    /// Returns only the names.
    pub async fn names(&self, path: &str) -> Result<Vec<String>, Error> {
        let entries = self.list(path).await?;
        Ok(entries.into_iter().map(|entry| entry.name).collect())
    }

    pub async fn make_folder(&self, path: &str) -> Result<(), Error> {
        let request = Request::MakeFolder {
            stick: self.stick(),
            path: path.len() as u64,
        };
        let outcome = self.job(request, path, "", &[]).await?;
        assert_eq!(outcome, Outcome::default());
        Ok(())
    }

    pub async fn remove(&self, path: &str, kind: EntryKind) -> Result<(), Error> {
        let request = Request::Remove {
            stick: self.stick(),
            path: path.len() as u64,
            kind,
        };
        let outcome = self.job(request, path, "", &[]).await?;
        assert_eq!(outcome, Outcome::default());
        Ok(())
    }

    pub async fn rename(&self, path: &str, new: &str) -> Result<(), Error> {
        let request = Request::Rename {
            stick: self.stick(),
            path: path.len() as u64,
            new: new.len() as u64,
        };
        let outcome = self.job(request, path, new, &[]).await?;
        assert_eq!(outcome, Outcome::default());
        Ok(())
    }

    pub async fn read(&self, path: &str, position: u64, bytes: u64) -> Result<Vec<u8>, Error> {
        let request = Request::Read {
            stick: self.stick(),
            path: path.len() as u64,
            position,
            bytes,
        };
        let outcome = self.job(request, path, "", &[]).await?;
        assert!(outcome.first <= bytes, "more than ordered");
        assert_eq!((outcome.second, outcome.third), (0, 0));
        Ok(self.take(DATA, usize::try_from(outcome.first).unwrap()))
    }

    /// Reads a file from its start to its end.
    pub async fn read_all(&self, path: &str) -> Result<Vec<u8>, Error> {
        let mut data = Vec::new();
        loop {
            let more = self.read(path, data.len() as u64, 65_536).await?;
            if more.is_empty() {
                return Ok(data);
            }
            data.extend(more);
        }
    }

    /// Writes once. Returns how many bytes were written, and the size of the file.
    pub async fn write(&self, path: &str, position: u64, data: &[u8]) -> Result<(u64, u64), Error> {
        let request = Request::Write {
            stick: self.stick(),
            path: path.len() as u64,
            position,
            bytes: data.len() as u64,
        };
        let outcome = self.job(request, path, "", data).await?;
        assert!((1..=data.len() as u64).contains(&outcome.first), "{outcome:?}");
        assert_eq!(outcome.third, 0);
        Ok((outcome.first, outcome.second))
    }

    /// Copies a file to the stick, as `files` does it for `cp`.
    pub async fn copy(&self, path: &str, data: &[u8]) -> Result<(), Error> {
        self.open(path, EMPTY).await?;
        let mut done = 0;
        while done < data.len() {
            let part = &data[done..data.len().min(done + 65_536)];
            let (written, size) = self.write(path, done as u64, part).await?;
            done += usize::try_from(written).unwrap();
            assert_eq!(size, done as u64);
        }
        Ok(())
    }

    /// Adds bytes to the end of a file.
    pub async fn append(&self, path: &str, data: &[u8]) -> Result<(u64, u64), Error> {
        self.write(path, END, data).await
    }

    /// Asks which version the server speaks.
    pub async fn describe(&self) -> Message {
        let message = Message::request(NUMBER, 0, [0; 4]);
        self.0.world.call_raw(self.0.number, message).await
    }
}
