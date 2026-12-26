//! The program `stick` on paper. A job ends only when the test says so.

use std::cell::{Cell, RefCell};
use std::collections::VecDeque;

use protocol::files::{DISK_FAILED, EntryKind, FULL};
use protocol::memory::{Access, SharedAccess};
use protocol::stick::{self, DATA, END, Outcome, Request, SECOND};
use protocol::{Argument, Error, Message, ProgramNumber, TypedAnswer as _, TypedRequest as _};
use runtime::kernel::Received;
use runtime::root::{Mapping, Root};
use runtime::stand_in::root::RootStandIn;
use runtime::stand_in::{Reachable, StandIn};

use crate::tree::Tree;

/// A job that has begun, as `files` has asked for it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Job {
    pub request: Request,
    /// The path in the job.
    pub path: String,
    /// The second one, or the name.
    pub second: String,
    data: Vec<u8>,
}

#[derive(Default)]
struct State {
    tree: Tree,
    /// 0 if there is none.
    stick: u64,
    is_protected: bool,
    buffer: Option<Mapping>,
    has_listener: bool,
    job: Option<Job>,
    result: Option<Result<Outcome, Error>>,
    /// All jobs that have ever begun.
    jobs: Vec<Job>,
    /// Errors for the next jobs, before they do anything.
    failures: VecDeque<Option<Error>>,
    /// How many bytes of a write there is room for.
    room: Option<usize>,
}

pub struct Paper {
    root: &'static StandIn<RootStandIn>,
    number: u64,
    state: RefCell<State>,
    /// Whether there is no place for `files`.
    pub is_full: Cell<bool>,
    /// How many requests have come, of any kind.
    pub requests: Cell<usize>,
}

impl Paper {
    pub fn new(root: &'static StandIn<RootStandIn>, number: u64) -> Self {
        Self {
            root,
            number,
            state: RefCell::default(),
            is_full: Cell::new(false),
            requests: Cell::new(0),
        }
    }

    /// Plugs in a stick with these files. A stick that is there goes.
    pub fn plug(&self, stick: u64, tree: Tree) {
        self.pull();
        let mut state = self.state.borrow_mut();
        state.stick = stick;
        state.tree = tree;
    }

    /// Pulls the stick out. "The stick is gone": the job fails with `DiskFailed`.
    pub fn pull(&self) {
        let mut state = self.state.borrow_mut();
        state.stick = 0;
        if state.job.take().is_some() {
            state.result = Some(Err(DISK_FAILED));
        }
    }

    pub fn protect(&self) {
        self.state.borrow_mut().is_protected = true;
    }

    /// Lets the job after `skip` others fail.
    pub fn fail(&self, skip: usize, error: Error) {
        let failures = &mut self.state.borrow_mut().failures;
        failures.resize(skip, None);
        failures.push_back(Some(error));
    }

    /// Limits how many bytes one job can write.
    pub fn limit(&self, room: Option<usize>) {
        self.state.borrow_mut().room = room;
    }

    pub fn tree(&self) -> Tree {
        self.state.borrow().tree.clone()
    }

    /// Changes the files, as if another computer had done it.
    pub fn change(&self, change: impl FnOnce(&mut Tree)) {
        change(&mut self.state.borrow_mut().tree);
    }

    /// The job that is running.
    pub fn job(&self) -> Option<Job> {
        self.state.borrow().job.clone()
    }

    /// All jobs so far.
    pub fn jobs(&self) -> Vec<Job> {
        self.state.borrow().jobs.clone()
    }

    /// Whether `files` has to hear of something.
    pub fn has_result(&self) -> bool {
        self.state.borrow().result.is_some()
    }

    /// Carries out the job. Returns whether there was one.
    pub fn finish(&self) -> bool {
        let mut state = self.state.borrow_mut();
        let Some(job) = state.job.take() else {
            return false;
        };
        let result = match state.failures.pop_front().flatten() {
            Some(error) => Err(error),
            None => state.carry_out(&job),
        };
        state.result = Some(result);
        true
    }

    fn answer(&self, client: ProgramNumber, request: Request) -> Result<stick::Answer, Error> {
        use stick::Answer;

        if self.is_full.get() {
            return Err(Error::LimitReached);
        }
        let mut state = self.state.borrow_mut();
        Ok(match request {
            Request::Describe => Answer::Describe {
                version: stick::VERSION,
            },
            Request::Buffer => {
                assert!(state.buffer.is_none(), "asked for the buffer again");
                let root = Root::with_calls(self.root.client(self.number));
                let mapping = root.map(stick::BUFFER_PAGES, Access::ReadWrite).unwrap();
                let number = root
                    .share(&mapping, SharedAccess::ReadWrite, client)
                    .unwrap();
                state.buffer = Some(mapping);
                Answer::Buffer(protocol::common::Buffer {
                    number,
                    pages: stick::BUFFER_PAGES,
                })
            }
            Request::Listen { .. } => {
                state.has_listener = true;
                Answer::Listen
            }
            Request::State => Answer::State {
                stick: state.stick,
                is_writable: state.stick != 0 && !state.is_protected,
            },
            Request::Result => match state.result.take() {
                Some(result) => Answer::Result(Some(result?)),
                None if state.job.is_some() => Answer::Result(None),
                None => return Err(Error::NotFound),
            },
            _ => {
                let answer = state.begin(request)?;
                let job = state.job.clone().unwrap();
                state.jobs.push(job);
                answer
            }
        })
    }
}

impl State {
    fn text(&self, place: usize, size: u64) -> String {
        assert!(size <= 4_096, "a length of {size}");
        let mut bytes = vec![0; usize::try_from(size).unwrap()];
        self.buffer
            .as_ref()
            .unwrap()
            .read(place as u64, &mut bytes)
            .unwrap();
        String::from_utf8(bytes).unwrap()
    }

    /// Checks a job, and remembers it.
    fn begin(&mut self, request: Request) -> Result<stick::Answer, Error> {
        use stick::Answer;

        assert!(
            self.buffer.is_some() && self.has_listener,
            "{request:?} comes too early"
        );
        let (stick, path, second, answer) = match request {
            Request::LookUp { stick, path } => (stick, path, 0, Answer::LookUp),
            Request::List { stick, path, after } => (stick, path, after, Answer::List),
            Request::MakeFolder { stick, path } => (stick, path, 0, Answer::MakeFolder),
            Request::Remove { stick, path, .. } => (stick, path, 0, Answer::Remove),
            Request::Rename { stick, path, new } => (stick, path, new, Answer::Rename),
            Request::Read { stick, path, .. } => (stick, path, 0, Answer::Read),
            Request::Write { stick, path, .. } => (stick, path, 0, Answer::Write),
            Request::Open { stick, path, .. } => (stick, path, 0, Answer::Open),
            _ => panic!("{request:?} is no job"),
        };
        let path = self.text(0, path);
        let second = self.text(SECOND, second);
        for text in [&path, &second] {
            // "names with one `/` between them, without one at the start or the end", "A path has no
            // `.` and no `..`."
            let is_good = |name| !matches!(name, "" | "." | "..");
            assert!(
                text.is_empty() || text.split('/').all(is_good),
                "{request:?}: {text:?}"
            );
        }
        let mut data = Vec::new();
        if let Request::Read { bytes, .. } | Request::Write { bytes, .. } = request {
            assert!((1..=65_536).contains(&bytes), "{request:?}");
            if matches!(request, Request::Write { .. }) {
                data = vec![0; usize::try_from(bytes).unwrap()];
                self.buffer
                    .as_ref()
                    .unwrap()
                    .read(DATA as u64, &mut data)
                    .unwrap();
            }
        }
        // "There is one job at a time", and `files` must know that.
        assert!(self.job.is_none(), "{request:?} during {:?}", self.job);
        assert!(self.result.is_none(), "{request:?} before the last result");
        if stick != self.stick || stick == 0 {
            return Err(Error::NotFound);
        }
        self.job = Some(Job {
            request,
            path,
            second,
            data,
        });
        Ok(answer)
    }

    fn put(&self, place: usize, bytes: &[u8]) {
        self.buffer
            .as_ref()
            .unwrap()
            .write(place as u64, bytes)
            .unwrap();
    }

    /// Returns the kind, the size and the time of a file, and leaves its path in the buffer.
    fn describe(&self, node: &crate::tree::Node) -> Outcome {
        // Rubbish behind the byte 0, so that nobody relies on the old path there.
        self.put(0, &[node.path.as_bytes(), b"\0/rubbish"].concat());
        Outcome {
            first: if node.bytes.is_some() { 1 } else { 2 },
            second: node.bytes.as_ref().map_or(0, |bytes| bytes.len() as u64),
            third: node.time,
        }
    }

    fn carry_out(&mut self, job: &Job) -> Result<Outcome, Error> {
        let path = &job.path;
        let changes = match job.request {
            Request::Open { how, .. } => how.number() & 2 != 0,
            Request::LookUp { .. } | Request::List { .. } | Request::Read { .. } => false,
            _ => true,
        };
        if changes && self.is_protected {
            return Err(Error::NotAllowed);
        }
        match job.request {
            Request::LookUp { .. } => {
                let node = self.tree.find(path)?;
                Ok(self.describe(&node))
            }
            Request::Open { how, .. } => {
                let node = self.tree.open(path, how.number())?;
                Ok(self.describe(&node))
            }
            Request::List { .. } => {
                if self.tree.find(path)?.bytes.is_some() {
                    return Err(protocol::files::NOT_A_FOLDER);
                }
                let mut bytes = Vec::new();
                let mut more = 0;
                for (name, node) in self.tree.children(path) {
                    if !job.second.is_empty() && name <= job.second {
                        continue;
                    }
                    if bytes.len() + 18 + name.len() > 65_536 - DATA + 8_192 {
                        more = 1;
                        break;
                    }
                    let size = node.bytes.as_ref().map_or(0, |bytes| bytes.len() as u64);
                    bytes.extend(size.to_le_bytes());
                    bytes.extend(node.time.to_le_bytes());
                    bytes.push(if node.bytes.is_some() { 1 } else { 2 });
                    bytes.push(u8::try_from(name.len()).unwrap());
                    bytes.extend(name.bytes());
                }
                self.put(DATA, &bytes);
                Ok(Outcome {
                    first: bytes.len() as u64,
                    second: more,
                    third: 0,
                })
            }
            Request::MakeFolder { .. } => self.tree.make_folder(path).map(|()| Outcome::default()),
            Request::Remove { kind, .. } => {
                let is_folder = kind == EntryKind::Folder;
                self.tree
                    .remove(path, is_folder)
                    .map(|()| Outcome::default())
            }
            Request::Rename { .. } => {
                let second = &job.second;
                self.tree.rename(path, second).map(|()| Outcome::default())
            }
            Request::Read {
                position, bytes, ..
            } => {
                let bytes = self.tree.read(path, position, bytes)?;
                self.put(DATA, &bytes);
                Ok(Outcome {
                    first: bytes.len() as u64,
                    second: 0,
                    third: 0,
                })
            }
            Request::Write { position, .. } => {
                let position = (position != END).then_some(position);
                let count = self.room.unwrap_or(usize::MAX).min(job.data.len());
                if count == 0 {
                    return Err(FULL);
                }
                let size = self.tree.write(path, position, &job.data[..count])?;
                Ok(Outcome {
                    first: count as u64,
                    second: size,
                    third: 0,
                })
            }
            _ => panic!("no job"),
        }
    }
}

impl Reachable for Paper {
    fn call(
        &self,
        client: ProgramNumber,
        message: Message,
        _: Option<abi::SlotName>,
    ) -> Result<Received, abi::Error> {
        self.requests.set(self.requests.get() + 1);
        let answer = match Request::decode(&message) {
            Ok(Request::Listen { .. }) if message.capability.is_none() => {
                Err(Error::InvalidArgument(Argument::Capability))
            }
            Ok(request) => self.answer(client, request),
            Err(error) => panic!("{message:?}: {error:?}"),
        };
        let answer = answer.map_or_else(|error| error.encode(), |answer| answer.encode());
        Ok(Received {
            badge: 0,
            label: answer.label,
            words: answer.words,
            has_capability: false,
            is_signal: false,
        })
    }

    fn tell_of_ends(&self) {}
}
