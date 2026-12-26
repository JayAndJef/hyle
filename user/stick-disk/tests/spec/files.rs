//! A client of the disk, which checks each answer against what it has asked for.

use std::cell::RefCell;

use protocol::disk::{
    Answer, BLOCK_SIZE, BUFFER_PAGES, DISK_FAILED, MAX_BLOCKS, PLACES, READ_ONLY, Request,
};
use protocol::{Error, Failure};
use runtime::root::Mapping;

use crate::driver::Handle;
use crate::image::{UNIT, UNITS, read_unit, unit};
use crate::judge::SLACK;
use crate::world::{MS, World};

/// What has begun at a place.
#[derive(Clone, Debug)]
struct Begun {
    first: u64,
    count: u64,
    /// The numbers of the writes, one for each block. For a read, what each block can show.
    writes: Option<Vec<u64>>,
    allowed: Vec<Vec<u64>>,
    /// How many excuses there were.
    excuses: usize,
    /// Whether somebody has written the same blocks at the same time.
    is_disputed: bool,
    /// Whether a `flush` has said something about it.
    is_flushed: bool,
}

impl Begun {
    fn has(&self, block: u64) -> bool {
        (self.first..self.first + self.count).contains(&block)
    }
}

/// The program `files`, as far as its disk is concerned.
pub struct Files {
    pub world: World,
    pub number: u64,
    pub buffer: Mapping,
    home: Handle,
    places: RefCell<[Option<Begun>; PLACES as usize]>,
}

/// Asks something as a client of the disk. Checks that the answer comes in time.
pub async fn ask(world: &World, number: u64, request: Request) -> Result<Answer, Error> {
    world.runs(number).await;
    let since = world.now();
    world.judge().wait(number, since);
    world.trace(|| format!("{number} asks {request:?}"));
    let answer = world.ask(number, request).await;
    world.trace(|| format!("{number} hears {answer:?}"));
    world.judge().stop_waiting(number);
    if world.had_clock_since(since) {
        // "Nobody waits for longer than 20 seconds."
        assert!(
            world.now() <= since + 20_000 * MS + SLACK,
            "{request:?} has waited for {} ms\n{}",
            (world.now() - since) / MS,
            world.judge().story()
        );
    }
    answer.map_err(|failure| match failure {
        Failure::Error(error) => error,
        other => panic!("{request:?}: {other:?}"),
    })
}

impl Files {
    /// Asks for the buffer, and maps it.
    pub async fn connect(world: &World, number: u64, home: &Handle) -> Result<Self, Error> {
        let answer = ask(world, number, Request::Buffer).await?;
        let Answer::Buffer(buffer) = answer else {
            panic!("another answer");
        };
        assert_eq!(buffer.pages, BUFFER_PAGES);
        // "A new client gets its buffer only when the disk has finished all of that."
        world.judge().all_have_ended();
        let root = world.root(number);
        let buffer = root.map_shared(buffer.number, None).unwrap();
        for place in 0..PLACES {
            let mut bytes = vec![1; 4096];
            buffer.read(place * 65_536, &mut bytes).unwrap();
            assert!(
                bytes.iter().all(|byte| *byte == 0),
                "the buffer is not empty"
            );
        }
        Ok(Self {
            world: world.clone(),
            number,
            buffer,
            home: home.clone(),
            places: RefCell::new([const { None }; PLACES as usize]),
        })
    }

    /// Waits for the service, and connects as program 60.
    pub async fn start(world: &World, home: &Handle) -> Self {
        world.offered().await;
        Self::connect(world, 60, home).await.unwrap()
    }

    pub async fn ask(&self, request: Request) -> Result<Answer, Error> {
        ask(&self.world, self.number, request).await
    }

    fn is_gone(&self) -> bool {
        self.world.judge().dead().is_some() || self.world.count_lines("is gone") > 0
    }

    pub async fn size(&self) -> Result<(u64, bool), Error> {
        let was_gone = self.world.judge().dead();
        let answer = self.ask(Request::Size).await;
        assert!(
            answer.is_err() || was_gone.is_none(),
            "`size` of a stick that is gone"
        );
        assert!(
            answer.is_ok() || self.is_gone(),
            "no `size` without a reason"
        );
        answer.map(|answer| match answer {
            Answer::Size {
                blocks,
                is_writable,
            } => (blocks, is_writable),
            _ => panic!("another answer"),
        })
    }

    /// Whether nothing has begun at this place.
    pub fn is_free(&self, place: u64) -> bool {
        self.places.borrow()[place as usize].is_none()
    }

    /// Returns the places at which something has begun.
    pub fn taken(&self) -> Vec<u64> {
        (0..PLACES).filter(|place| !self.is_free(*place)).collect()
    }

    fn check_begun(&self, was_gone: bool, answer: &Result<Answer, Error>) {
        match answer {
            Ok(_) => assert!(!was_gone, "a request begins at a stick that is gone"),
            Err(error) if *error == DISK_FAILED => {
                assert!(self.is_gone(), "no request begins without a reason");
            }
            Err(error) => assert_eq!(*error, READ_ONLY),
        }
    }

    /// Begins to write blocks with contents that nobody has written before.
    pub async fn begin_write(&self, first: u64, count: u64, place: u64) -> Result<(), Error> {
        assert!(self.is_free(place) && (1..=MAX_BLOCKS).contains(&count));
        self.world.runs(self.number).await;
        let judge = self.world.judge();
        let was_gone = judge.dead().is_some();
        let excuses = judge.excuses();
        let blocks = first..first + count;
        let writes: Vec<u64> = blocks
            .clone()
            .map(|block| judge.begin_write(block))
            .collect();
        let mut bytes = Vec::new();
        for (block, id) in blocks.clone().zip(&writes) {
            for index in 0..UNITS {
                bytes.extend(unit(*id, block * UNITS + index));
            }
        }
        let start = place * MAX_BLOCKS * BLOCK_SIZE;
        self.buffer.write(start, &bytes).unwrap();
        let request = Request::BeginWrite {
            first,
            count,
            place,
        };
        // The server can carry it out before this client hears of it.
        let mut places = self.places.borrow().clone();
        let mut is_disputed = false;
        for begun in places.iter_mut().flatten() {
            for (block, id) in blocks.clone().zip(&writes) {
                if begun.has(block) {
                    is_disputed = true;
                    begun.is_disputed = true;
                    if let Some(allowed) = begun.allowed.get_mut((block - begun.first) as usize) {
                        allowed.push(*id);
                    }
                }
            }
        }
        *self.places.borrow_mut() = places;
        let answer = self.ask(request).await;
        // "The client can change the place then."
        self.buffer.write(start, &vec![0xee; bytes.len()]).unwrap();
        self.check_begun(was_gone, &answer);
        for (block, id) in blocks.zip(&writes) {
            if answer.is_ok() {
                judge.has_begun(block, *id);
            } else {
                judge.refuse_write(block, *id);
            }
        }
        answer?;
        self.places.borrow_mut()[place as usize] = Some(Begun {
            first,
            count,
            writes: Some(writes),
            allowed: Vec::new(),
            excuses,
            is_disputed,
            is_flushed: false,
        });
        Ok(())
    }

    /// Begins to read blocks.
    pub async fn begin_read(&self, first: u64, count: u64, place: u64) -> Result<(), Error> {
        assert!(self.is_free(place));
        let judge = self.world.judge();
        let was_gone = judge.dead().is_some();
        let excuses = judge.excuses();
        let blocks = first..first + count;
        let is_disputed = {
            let places = self.places.borrow();
            let mut writes = places
                .iter()
                .flatten()
                .filter(|begun| begun.writes.is_some());
            writes.any(|begun| blocks.clone().any(|block| begun.has(block)))
        };
        let request = Request::BeginRead {
            first,
            count,
            place,
        };
        let answer = self.ask(request).await;
        self.check_begun(was_gone, &answer);
        answer?;
        self.places.borrow_mut()[place as usize] = Some(Begun {
            first,
            count,
            writes: None,
            allowed: blocks.map(|block| judge.list(block)).collect(),
            excuses,
            is_disputed,
            is_flushed: false,
        });
        Ok(())
    }

    /// Waits for the request at this place, and checks what it has done.
    pub async fn finish(&self, place: u64) -> Result<(), Error> {
        let judge = self.world.judge();
        assert!(!self.is_free(place));
        let answer = self.ask(Request::Finish { place }).await;
        let begun = self.places.borrow_mut()[place as usize].take().unwrap();
        let has_excuse = judge.excuses() > begun.excuses || self.is_gone();
        if let Err(error) = answer {
            assert_eq!(error, DISK_FAILED);
            assert!(has_excuse, "{begun:?} fails without a reason");
        }
        if let Some(writes) = &begun.writes {
            for (block, id) in (begun.first..).zip(writes) {
                judge.finish_write(block, *id, answer.is_ok());
                let stick = self.home.borrow();
                if answer.is_ok() && !begun.is_disputed && !has_excuse && stick.is_home() {
                    let visible = stick.visible_block(block);
                    assert_eq!(visible, vec![*id; 8], "block {block} is not written");
                }
            }
            if answer.is_err() && !begun.is_flushed {
                judge.write_fails();
            }
        } else if answer.is_ok() {
            self.check_read(place, &begun, has_excuse);
        }
        answer.map(|_| ())
    }

    fn check_read(&self, place: u64, begun: &Begun, has_excuse: bool) {
        let mut bytes = vec![0; (begun.count * BLOCK_SIZE) as usize];
        let start = place * MAX_BLOCKS * BLOCK_SIZE;
        self.buffer.read(start, &mut bytes).unwrap();
        for (block, bytes) in (begun.first..).zip(bytes.chunks(BLOCK_SIZE as usize)) {
            let allowed = &begun.allowed[(block - begun.first) as usize];
            let mut ids = Vec::new();
            for (index, bytes) in (0..).zip(bytes.chunks(UNIT)) {
                let Some((id, written_for)) = read_unit(bytes) else {
                    panic!("block {block} brings something that nobody has written");
                };
                if id != 0 {
                    assert_eq!(written_for, block * UNITS + index, "bytes of another place");
                }
                assert!(
                    allowed.contains(&id),
                    "block {block} brings {id}, not {allowed:?}"
                );
                ids.push(id);
            }
            if !begun.is_disputed && !has_excuse && self.home.borrow().is_home() {
                assert_eq!(
                    ids,
                    self.home.borrow().visible_block(block),
                    "block {block}"
                );
            }
        }
    }

    /// Stores everything. If the server says so, it must be true from now on.
    pub async fn flush(&self) -> Result<(), Error> {
        let judge = self.world.judge();
        let was_gone = judge.dead().is_some();
        let answer = self.ask(Request::Flush).await;
        for begun in self.places.borrow_mut().iter_mut().flatten() {
            begun.is_flushed = true;
        }
        if let Err(error) = answer {
            assert_eq!(error, DISK_FAILED);
            assert!(
                judge.has_excuse_since_flush() || self.is_gone(),
                "`flush` fails without a reason"
            );
        } else {
            assert!(!was_gone, "`flush` of a stick that is gone");
        }
        judge.flush(answer.is_ok());
        self.home.borrow().check_all();
        answer.map(|_| ())
    }

    /// Writes one request, and waits for its end.
    pub async fn write(&self, first: u64, count: u64) -> Result<(), Error> {
        let place = (0..PLACES).find(|place| self.is_free(*place)).unwrap();
        self.begin_write(first, count, place).await?;
        self.finish(place).await
    }

    /// Reads one request, and waits for its end.
    pub async fn read(&self, first: u64, count: u64) -> Result<(), Error> {
        let place = (0..PLACES).find(|place| self.is_free(*place)).unwrap();
        self.begin_read(first, count, place).await?;
        self.finish(place).await
    }

    /// Checks that everything works.
    pub async fn assert_works(&self) {
        assert_eq!(self.write(3, 2).await, Ok(()));
        assert_eq!(self.flush().await, Ok(()));
        assert_eq!(self.read(2, 5).await, Ok(()));
    }

    /// Checks "When the stick is gone".
    pub async fn assert_gone(&self) {
        let world = &self.world;
        assert_eq!(
            world.count_lines("ERROR stick-disk: the stick with /home is gone"),
            1
        );
        assert_eq!(self.ask(Request::Size).await, Err(DISK_FAILED));
        assert_eq!(self.ask(Request::Flush).await, Err(DISK_FAILED));
        let place = (0..PLACES).find(|place| self.is_free(*place)).unwrap();
        for first in [0, 1 << 40] {
            let count = 1;
            // "The disk does not become ready" comes before "behind the end".
            let read = Request::BeginRead {
                first,
                count,
                place,
            };
            assert_eq!(self.ask(read).await, Err(DISK_FAILED));
            let write = Request::BeginWrite {
                first,
                count,
                place,
            };
            assert_eq!(self.ask(write).await, Err(DISK_FAILED));
        }
        assert_eq!(
            self.ask(Request::Finish { place }).await,
            Err(Error::NotFound)
        );
        let Ok(Answer::Describe { .. }) = self.ask(Request::Describe).await else {
            panic!("no `describe`");
        };
        let Ok(Answer::Buffer(_)) = self.ask(Request::Buffer).await else {
            panic!("no `buffer`");
        };
    }
}
