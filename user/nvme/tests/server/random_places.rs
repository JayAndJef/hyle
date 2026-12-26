//! Long random sequences with several requests in progress, while the disk fails, stops, lies and
//! is late, and while clocks and clients end. The model knows:
//!
//! - which bytes each block can have, also while writes to it are in progress,
//! - which requests can fail, because the disk has done something wrong while they were running,
//! - when `flush` must fail, and that it never hides a write that has failed.
//!
//! The disk on paper checks everything else: that no two requests share RAM, and that nobody
//! touches this RAM too early.

use proptest::prelude::*;
use protocol::disk::{Answer, DISK_FAILED, Request};
use protocol::{Error, Failure};
use runtime::root::Mapping;

use crate::paper::{Act, Where};
use crate::world::{CLIENT, Computer, Parts, SECOND};

/// How many blocks the disk has. There are few, so that many requests name the same ones.
const BLOCKS: u64 = 20;
const BLOCK: usize = 4_096;
const PLACE: usize = 16 * BLOCK;

#[derive(Clone, Debug)]
enum Step {
    /// The place, the first block, and how many.
    Read(usize, u64, u64),
    /// The same, and a byte that makes the blocks different from most others.
    Write(usize, u64, u64, u8),
    Finish(usize),
    /// Calls `finish`, but does not wait for the answer.
    Impatient(usize),
    Flush,
    /// Lets so many microseconds pass.
    Pass(u64),
    /// How the disk treats the next request.
    Act(Act),
    ResetTakes(u64),
    LoseClock(u64, Option<u64>),
    StartClock,
    FalseAlarms(bool),
    NewClient,
}

fn act() -> impl Strategy<Value = Act> {
    prop_oneof![
        3 => (0..3 * SECOND).prop_map(Act::Work),
        // Too late, perhaps while the reset is running.
        2 => (5 * SECOND + 200_000..7 * SECOND).prop_map(Act::Work),
        1 => Just(Act::Silent),
        3 => (0..4_u8, any::<u8>()).prop_map(|(kind, code)| Act::Status(kind, code)),
        // Not the number of another command that is in progress. The driver could not notice that.
        1 => (0..=0x7fff_u16).prop_map(|bits| Act::Id(0x8000 | bits)),
        1 => (1..=u16::MAX).prop_map(Act::Queue),
        1 => (1..=u16::MAX).prop_map(Act::Head),
        1 => Just(Act::Twice),
        1 => Just(Act::Phase),
        1 => Just(Act::Never),
        1 => Just(Act::Noise),
        2 => Just(Act::Stop),
        1 => Just(Act::Forget),
    ]
}

/// What the disk is like.
#[derive(Clone, Copy, Debug)]
struct Shape {
    sector: usize,
    place: Where,
    /// How many entries a queue can have.
    queue: u64,
    /// MDTS.
    limit: u8,
    /// The distance between two doorbells, as a power of 2.
    stride: u64,
    /// How many commands it works on at once.
    width: usize,
    has_cache: bool,
}

fn shape() -> impl Strategy<Value = Shape> {
    let any = (
        prop::sample::select(vec![512, 4_096]),
        prop::sample::select(vec![Where::Everything, Where::Middle]),
        prop::sample::select(vec![2, 3, 8, 11]),
        0..6_u8,
        0..11_u64,
        prop::sample::select(vec![1, 2, usize::MAX]),
        any::<bool>(),
    );
    any.prop_map(
        |(sector, place, queue, limit, stride, width, has_cache)| Shape {
            sector,
            place,
            queue,
            limit,
            stride,
            width,
            has_cache,
        },
    )
}

/// A disk that begins with each command at once.
fn simple_shape() -> impl Strategy<Value = Shape> {
    let queue = prop::sample::select(vec![11, 64, 65_536]);
    (shape(), queue).prop_map(|(shape, queue)| Shape {
        queue,
        limit: 0,
        width: usize::MAX,
        ..shape
    })
}

fn step() -> impl Strategy<Value = Step> {
    let blocks = || (0..BLOCKS).prop_flat_map(|first| (Just(first), 1..=(BLOCKS - first).min(16)));
    prop_oneof![
        8 => (0..8_usize, blocks()).prop_map(|(place, (first, count))| Step::Read(place, first, count)),
        8 => (0..8_usize, blocks(), any::<u8>())
            .prop_map(|(place, (first, count), seed)| Step::Write(place, first, count, seed)),
        12 => (0..8_usize).prop_map(Step::Finish),
        2 => (0..8_usize).prop_map(Step::Impatient),
        2 => Just(Step::Flush),
        2 => (0..2 * SECOND).prop_map(Step::Pass),
        4 => act().prop_map(Step::Act),
        1 => (0..SECOND).prop_map(Step::ResetTakes),
        1 => (0..4 * SECOND, prop::option::of(0..2 * SECOND))
            .prop_map(|(ends, starts)| Step::LoseClock(ends, starts)),
        2 => Just(Step::StartClock),
        1 => any::<bool>().prop_map(Step::FalseAlarms),
        1 => Just(Step::NewClient),
    ]
}

/// What a write has perhaps left in a block.
#[derive(Clone)]
struct Version {
    bytes: Vec<u8>,
    /// Which write it was.
    write: usize,
    /// How many requests had begun when the client has heard of its end. `None` before that.
    ended: Option<usize>,
}

/// A request that has begun.
struct Running {
    is_write: bool,
    first: usize,
    count: usize,
    /// What the disk does with it.
    act: Act,
    /// How many requests had begun before it.
    number: usize,
    /// For a read: what each block can hold, from its begin on.
    versions: Vec<Vec<Version>>,
    /// Whether a write to one of the blocks was in progress at any time.
    overlaps: bool,
    /// Whether it can fail.
    can_fail: bool,
    /// What a `flush` has said that came after its begin.
    flush: Option<bool>,
}

impl Running {
    /// Whether the disk does it right, and in time.
    fn is_good(&self) -> bool {
        is_good(self.act)
    }

    /// Whether the server must notice that it has failed.
    fn must_fail(&self) -> bool {
        match self.act {
            Act::Status(kind, code) => (kind, code) != (0, 0),
            Act::Id(_) | Act::Queue(_) | Act::Phase => true,
            Act::Never | Act::Noise | Act::Stop | Act::Forget => true,
            _ => false,
        }
    }
}

fn is_good(act: Act) -> bool {
    match act {
        Act::Silent | Act::Status(0, 0) => true,
        Act::Work(takes) => takes <= 3 * SECOND,
        _ => false,
    }
}

struct Model {
    computer: Computer,
    client: u64,
    buffer: Mapping,
    blocks: Vec<Vec<Version>>,
    places: [Option<Running>; 8],
    /// How many requests have begun.
    count: usize,
    /// How many resets there were when the client has heard of the first write that has worked,
    /// after the last `flush`.
    unstored: Option<u32>,
    /// Whether the client has heard of a failed write that no `flush` has told of.
    has_failed: bool,
    /// Whether anything can have failed since the last `flush`.
    flush_can_fail: bool,
    /// Whether each request gets to the disk at once, as one command. Otherwise some wait, and the
    /// model does not know which of them the disk treats badly. So it accepts any failure as soon
    /// as the disk has done anything wrong.
    is_exact: bool,
    is_bad: bool,
    /// Whether a reset can lose something.
    has_cache: bool,
}

const FAILED: Result<Answer, Failure> = Err(Failure::Error(DISK_FAILED));

impl Model {
    fn new(is_steady: bool, shape: Shape) -> Self {
        let Shape { sector, place, .. } = shape;
        let parts = Parts::shaped(BLOCKS, sector, place, is_steady, |world| {
            let disk = &mut world.disk;
            disk.capabilities =
                disk.capabilities & !0xffff | (shape.queue - 1) | shape.stride << 32;
            disk.controller[77] = shape.limit;
            disk.controller[525] = u8::from(shape.has_cache);
            disk.width = shape.width;
        });
        let old = |number| parts.world.get().disk.block(number);
        let old: Vec<_> = (0..BLOCKS).map(old).collect();
        let first = |bytes: &[u8]| Version {
            bytes: bytes.to_vec(),
            write: 0,
            ended: Some(0),
        };
        let computer = parts.into_computer();
        Self {
            client: CLIENT,
            buffer: computer.open_buffer(CLIENT).unwrap(),
            computer,
            blocks: old.iter().map(|bytes| vec![first(bytes)]).collect(),
            places: Default::default(),
            count: 0,
            unstored: None,
            has_failed: false,
            flush_can_fail: false,
            is_exact: shape.limit == 0 && shape.queue > 9 && shape.width == usize::MAX,
            is_bad: false,
            has_cache: shape.has_cache,
        }
    }

    fn ask(&self, request: Request) -> Result<Answer, Failure> {
        self.computer.ask_as(self.client, request)
    }

    fn acts(&self) -> usize {
        self.computer.world.get().disk.acts.len()
    }

    /// From now on, everything that is in progress can fail.
    fn doubt(&mut self) {
        self.flush_can_fail = true;
        for running in self.places.iter_mut().flatten() {
            running.can_fail = true;
        }
    }

    fn begin(&mut self, place: usize, first: u64, count: u64, seed: Option<u8>) {
        let act = self.computer.world.get().disk.acts.front().copied();
        let act = act.filter(|_| self.is_exact);
        let (index, length) = (first as usize, count as usize);
        let start = (place * PLACE) as u64;
        let is_taken = self.places[place].is_some();
        let number = place as u64;
        let new: Vec<_> = (0..count)
            .map(|block| vec![seed.unwrap_or(0) ^ block as u8; BLOCK])
            .collect();
        let request = if seed.is_some() {
            if !is_taken {
                self.buffer.write(start, &new.concat()).unwrap();
            }
            Request::BeginWrite {
                first,
                count,
                place: number,
            }
        } else {
            Request::BeginRead {
                first,
                count,
                place: number,
            }
        };
        let answer = self.ask(request);
        if is_taken {
            assert_eq!(answer, Err(Error::AlreadyExists.into()));
            return;
        }
        assert!(answer.is_ok(), "{answer:?}");
        if seed.is_some() {
            // The server has its own copy.
            self.buffer.write(start, &[0xdd; PLACE]).unwrap();
        }

        self.count += 1;
        let blocks = index..index + length;
        let is_doubtful = self.places.iter().flatten().any(|other| !other.is_good());
        let mut running = Running {
            is_write: seed.is_some(),
            first: index,
            count: length,
            act: act.unwrap_or(Act::Work(100)),
            number: self.count,
            versions: self.blocks[blocks.clone()].to_vec(),
            overlaps: false,
            can_fail: is_doubtful,
            flush: None,
        };
        for other in self.places.iter_mut().flatten() {
            let start = other.first;
            let shares = start < blocks.end && blocks.start < start + other.count;
            if !shares {
                continue;
            }
            running.overlaps |= other.is_write;
            other.overlaps |= seed.is_some();
            if seed.is_some() {
                for (number, bytes) in blocks.clone().zip(&new) {
                    if let Some(versions) = number
                        .checked_sub(start)
                        .and_then(|number| other.versions.get_mut(number))
                    {
                        versions.push(Version {
                            bytes: bytes.clone(),
                            write: self.count,
                            ended: None,
                        });
                    }
                }
            }
        }
        if seed.is_some() {
            for (versions, bytes) in self.blocks[blocks].iter_mut().zip(new) {
                versions.push(Version {
                    bytes,
                    write: self.count,
                    ended: None,
                });
            }
        }
        let is_good = running.is_good();
        self.places[place] = Some(running);
        if !is_good {
            self.doubt();
        }
        self.flush_can_fail |= is_doubtful;
    }

    fn finish(&mut self, place: usize) {
        let answer = self.ask(Request::Finish {
            place: place as u64,
        });
        self.check(place, answer);
    }

    /// Checks what `finish` has answered.
    fn check(&mut self, place: usize, answer: Result<Answer, Failure>) {
        let Some(running) = self.places[place].take() else {
            assert_eq!(answer, Err(Error::NotFound.into()));
            return;
        };
        let has_worked = answer.is_ok();
        assert!(has_worked || answer == FAILED, "{answer:?}");
        let act = running.act;
        let can_fail = running.can_fail || self.is_bad;
        assert!(has_worked || can_fail, "nothing was wrong: {act:?}");
        assert!(!has_worked || !running.must_fail(), "a lie: {act:?}");
        let blocks = running.first..running.first + running.count;
        if running.is_write {
            if !has_worked {
                assert_ne!(running.flush, Some(true), "`flush` has not told of this");
                self.has_failed |= running.flush.is_none();
            } else if running.flush.is_none() {
                let resets = self.computer.world.get().disk.resets;
                self.unstored.get_or_insert(resets);
            }
            self.end_write(&running, has_worked && act != Act::Status(0, 0));
        } else if has_worked && act != Act::Status(0, 0) {
            let mut bytes = vec![0; running.count * BLOCK];
            self.buffer
                .read((place * PLACE) as u64, &mut bytes)
                .unwrap();
            for ((number, bytes), versions) in
                blocks.zip(bytes.chunks(BLOCK)).zip(&running.versions)
            {
                for (sector, bytes) in bytes.chunks(512).enumerate() {
                    let place = sector * 512..(sector + 1) * 512;
                    let is_known = versions
                        .iter()
                        .any(|version| version.bytes[place.clone()] == *bytes);
                    assert!(is_known, "nobody has written this to block {number}");
                }
                if !running.overlaps {
                    // From now on, it stays the same.
                    self.blocks[number] = vec![Version {
                        bytes: bytes.to_vec(),
                        write: 0,
                        ended: Some(running.number),
                    }];
                }
            }
        }
    }

    /// Notes that no part of a write can come any more. If it is certain that it has worked,
    /// whatever has ended before its begin is gone.
    fn end_write(&mut self, running: &Running, is_certain: bool) {
        for versions in &mut self.blocks[running.first..running.first + running.count] {
            if is_certain {
                versions
                    .retain(|version| version.ended.is_none_or(|ended| ended >= running.number));
            }
            for version in versions.iter_mut() {
                if version.write == running.number && version.write != 0 {
                    version.ended = Some(self.count);
                }
            }
        }
    }

    fn flush(&mut self) {
        let (resets, act) = {
            let world = self.computer.world.get();
            (world.disk.resets, world.disk.acts.front().copied())
        };
        let before = self.acts();
        let is_lost = self.unstored.take().is_some_and(|before| before != resets);
        let is_lost = is_lost && self.has_cache;
        let must_fail = std::mem::take(&mut self.has_failed) || is_lost;
        let answer = self.ask(Request::Flush);
        let is_sent = self.is_exact && self.acts() < before;
        if let Some(act) = act.filter(|_| is_sent) {
            if !is_good(act) {
                self.doubt();
            }
            if matches!(act, Act::Status(0, 1..) | Act::Never | Act::Stop) {
                assert_eq!(answer, FAILED, "{act:?}");
            }
        }
        let has_worked = answer.is_ok();
        assert!(has_worked || answer == FAILED, "{answer:?}");
        assert!(
            has_worked || self.flush_can_fail || must_fail || self.is_bad,
            "nothing was wrong"
        );
        assert!(!has_worked || !must_fail, "something is not stored");
        {
            let world = self.computer.world.get();
            assert_eq!(world.disk.count_writes(), 0, "a write is in progress");
        }
        self.flush_can_fail = false;
        for running in self.places.iter_mut().flatten() {
            self.flush_can_fail |= !running.is_good() || running.can_fail;
            if running.is_write {
                running.flush.get_or_insert(has_worked);
            }
        }
    }

    fn take(&mut self, step: Step) {
        let world = self.computer.world.clone();
        let now = world.get().now;
        match step {
            Step::Read(place, first, count) => self.begin(place, first, count, None),
            Step::Write(place, first, count, seed) => self.begin(place, first, count, Some(seed)),
            Step::Finish(place) => self.finish(place),
            Step::Impatient(place) => {
                let request = Request::Finish {
                    place: place as u64,
                };
                let waiting = self.computer.begin_as(self.client, request);
                if let Some(answer) = waiting.result() {
                    return self.check(place, answer);
                }
                let answer = self.ask(Request::Describe);
                assert!(answer.is_ok());
                let gone = Err(Error::Gone.into());
                match waiting.result() {
                    Some(answer) if answer != gone => self.check(place, answer),
                    result => assert_eq!(result, Some(gone)),
                }
            }
            Step::Flush => self.flush(),
            Step::Pass(time) => self.computer.pass(time),
            Step::Act(act) => {
                // The model would have to know which blocks are wrong then.
                let act = match act {
                    Act::Status(0, 0) if !self.is_exact => Act::Status(0, 6),
                    act => act,
                };
                self.is_bad |= !self.is_exact;
                world.get().disk.acts = [act].into();
            }
            Step::ResetTakes(takes) => world.get().disk.reset_takes = takes,
            Step::LoseClock(ends, starts) => {
                world.get().clock_ends = Some(now + ends);
                world.get().clock_starts = starts.map(|starts| now + ends + starts);
            }
            Step::StartClock => world.start_clock(),
            Step::FalseAlarms(has_some) => world.get().has_false_alarms = has_some,
            Step::NewClient => {
                self.computer.end(self.client);
                self.client = self.client.max(499) + 1;
                self.buffer = self.computer.open_buffer(self.client).unwrap();
                {
                    let world = world.get();
                    assert_eq!(world.disk.count_writes(), 0, "a write is in progress");
                }
                for place in 0..8 {
                    if let Some(running) = self.places[place].take() {
                        self.flush_can_fail |= running.can_fail;
                        self.end_write(&running, false);
                    }
                }
            }
        }
    }
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(192))]

    #[test]
    fn several_requests_do_what_a_model_does(
        is_steady in any::<bool>(),
        shape in prop_oneof![shape(), simple_shape()],
        steps in prop::collection::vec(step(), 1..80),
    ) {
        let mut model = Model::new(is_steady, shape);
        for step in steps {
            model.take(step);
        }
        // Everything ends.
        for place in 0..8 {
            model.finish(place);
        }
        model.flush();
    }
}
