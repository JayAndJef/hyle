//! Long random sequences of everything at once, on a line that loses, doubles, damages and delays
//! packets. Each number of a sequence always gives the same one.

use std::collections::BTreeMap;

use crate::judge::Flow;
use crate::lan::{
    ALIVE, BY_HAND, Dice, FAR, FRIEND, Manner, OWN, Peer, STRANGER, Trouble, echo, text,
};
use crate::wire::{ACK, PSH, RST};
use crate::world::{
    CLOSE, FINISH, GONE, LIMIT, NOT_ALLOWED, Program, RESET, Request, STATE, STOP, TIMED_OUT, World,
};

/// What a program has done with a connection.
#[derive(Default)]
struct Stream {
    flow: Option<Flow>,
    written: Vec<u8>,
    read: usize,
    has_finished: bool,
    has_read_end: bool,
    /// The error that `read` has brought. After one of `write`, there can be bytes to read.
    error: Option<(u64, u64)>,
    has_failed: bool,
}

enum Doing {
    Connect,
    Accept,
    Read(u64),
    Write(u64, Vec<u8>),
}

/// A program, its streams, and what it waits for.
struct Actor<'w> {
    program: Program<'w>,
    streams: BTreeMap<u64, Stream>,
    listener: Option<(u64, u16)>,
    waits_for: Option<(Doing, Request)>,
}

struct Chaos<'w> {
    world: &'w World,
    dice: Dice,
    actors: Vec<Actor<'w>>,
    /// Everything that the other sides have sent or will send, and whether they broke it off.
    said: BTreeMap<Flow, Vec<u8>>,
    broken: BTreeMap<Flow, bool>,
    next: u64,
    port: u16,
}

impl Actor<'_> {
    /// Looks whether the answer is there, and whether it is right.
    fn look(&mut self, chaos: &mut Shared<'_>) {
        let Some((_, request)) = &self.waits_for else {
            return;
        };
        let Some(answer) = request.answer() else {
            return;
        };
        let (doing, request) = self.waits_for.take().unwrap();
        match doing {
            Doing::Connect => match answer {
                Ok([stream, 0, 0, 0]) => self.learn(stream, chaos),
                Ok(words) => panic!("{words:?}"),
                Err(error) => assert!([LIMIT, TIMED_OUT].contains(&error), "{error:?}"),
            },
            Doing::Accept => match answer {
                Ok([stream, ..]) => self.learn(stream, chaos),
                Err(error) => assert_eq!(error, LIMIT),
            },
            Doing::Read(number) => {
                let bytes = answer.map(|_| self.program.bytes(&request).unwrap());
                let stream = self.streams.get_mut(&number).unwrap();
                let flow = stream.flow.unwrap();
                let said = &chaos.said[&flow];
                match bytes {
                    Ok(bytes) if bytes.is_empty() => {
                        assert_eq!(stream.read, said.len(), "the end is too early");
                        assert!(chaos.world.peer(flow).has_sent_end, "nobody has ended it");
                        stream.has_read_end = true;
                    }
                    Ok(bytes) => {
                        assert!(!stream.has_read_end && stream.error.is_none());
                        let right = &said[stream.read..][..bytes.len()];
                        assert_eq!(bytes, right, "other bytes than were sent");
                        stream.read += bytes.len();
                    }
                    Err(error) => {
                        stream.fails(error, chaos);
                        assert!(!stream.has_read_end, "an error after the end");
                        stream.error = Some(error);
                    }
                }
            }
            Doing::Write(number, bytes) => {
                let stream = self.streams.get_mut(&number).unwrap();
                match answer {
                    Ok([count, 0, 0, 0]) => {
                        let count = usize::try_from(count).unwrap();
                        assert!((1..=bytes.len()).contains(&count) && !stream.has_finished);
                        stream.written.extend(&bytes[..count]);
                    }
                    Ok(words) => panic!("{words:?}"),
                    Err(NOT_ALLOWED) => assert!(stream.has_finished),
                    Err(error) => stream.fails(error, chaos),
                }
            }
        }
    }

    fn learn(&mut self, number: u64, chaos: &mut Shared<'_>) {
        let flow = self.program.flow(number);
        chaos.said.entry(flow).or_default();
        let stream = Stream {
            flow: Some(flow),
            ..Stream::default()
        };
        assert!(self.streams.insert(number, stream).is_none());
    }

    /// Takes the next request, which ends the one that waits.
    fn give_up(&mut self, chaos: &mut Shared<'_>) {
        self.look(chaos);
        if let Some((_, request)) = self.waits_for.take() {
            self.program.ask(STATE, [0; 4]).unwrap();
            assert_eq!(request.now(), Err(GONE));
        }
    }
}

impl Stream {
    /// An error is right only if the other side has broken it off, or if so many packets get lost
    /// that nothing comes for 60 seconds.
    fn fails(&mut self, error: (u64, u64), chaos: &Shared<'_>) {
        self.has_failed = true;
        if error == TIMED_OUT && chaos.world.lan().trouble.lost > 10 {
            return;
        }
        assert_eq!(error, RESET);
        assert!(
            chaos.broken.contains_key(&self.flow.unwrap()),
            "nobody has broken it off"
        );
    }
}

/// What all programs share.
struct Shared<'w> {
    world: &'w World,
    said: &'w mut BTreeMap<Flow, Vec<u8>>,
    broken: &'w BTreeMap<Flow, bool>,
}

impl<'w> Chaos<'w> {
    fn new(world: &'w World, seed: u64) -> Self {
        let mut chaos = Self {
            world,
            dice: Dice::new(seed),
            actors: Vec::new(),
            said: BTreeMap::new(),
            broken: BTreeMap::new(),
            next: 100,
            port: 1_000,
        };
        for _ in 0..4 {
            chaos.start();
        }
        chaos
    }

    fn start(&mut self) {
        self.next += 1;
        let program = self.world.program(self.next);
        program.buffer();
        self.actors.push(Actor {
            program,
            streams: BTreeMap::new(),
            listener: None,
            waits_for: None,
        });
    }

    /// Lets one program do something.
    fn with(&mut self, index: usize, act: impl FnOnce(&mut Actor<'w>, &mut Shared<'_>)) {
        let mut shared = Shared {
            world: self.world,
            said: &mut self.said,
            broken: &self.broken,
        };
        act(&mut self.actors[index], &mut shared);
    }

    fn look(&mut self) {
        for index in 0..self.actors.len() {
            self.with(index, |actor, shared| actor.look(shared));
        }
        // What has arrived there is the beginning of what was written.
        for actor in &self.actors {
            for stream in actor.streams.values() {
                let peer = self.world.peer(stream.flow.unwrap());
                assert!(
                    stream.written.starts_with(&peer.got) || peer.got.len() > stream.written.len()
                );
                if peer.has_end {
                    assert!(stream.has_finished);
                }
            }
        }
    }

    fn manner(&mut self) -> Manner {
        Manner {
            room: [1, 100, 5_000, 65_535, 300_000][self.dice.below(5)].max(500),
            most: [None, Some(100), Some(536), Some(1_460)][self.dice.below(4)],
            scale: [None, Some(0), Some(5)][self.dice.below(3)],
            ..ALIVE
        }
    }

    /// Returns the connections whose other side can still say something.
    fn talking(&self) -> Vec<Flow> {
        let lan = self.world.lan();
        let flows = self.said.keys().filter(|flow| {
            let peer = &lan.peers[*flow];
            !peer.is_gone && !peer.wants_end
        });
        flows.copied().collect()
    }

    fn step(&mut self) {
        let world = self.world;
        let index = self.dice.below(self.actors.len());
        let action = self.dice.below(100);
        let streams: Vec<_> = self.actors[index].streams.keys().copied().collect();
        let stream = (!streams.is_empty()).then(|| streams[self.dice.below(streams.len())]);
        let is_free = self.actors[index].waits_for.is_none();
        match (action, stream) {
            (0..10, _) if is_free => {
                self.port += 1;
                let manner = self.manner();
                let host = [FRIEND, FAR][self.dice.below(2)];
                world.lan().servers.insert((host, self.port), manner);
                let actor = &mut self.actors[index];
                let request = actor.program.connect(host, self.port);
                actor.waits_for = Some((Doing::Connect, request));
            }
            (10..15, _) if is_free => {
                let port = 80 + u16::try_from(index).unwrap();
                let actor = &mut self.actors[index];
                match actor.listener {
                    None => {
                        let listener = actor.program.listen(port);
                        actor.listener = listener.ok().map(|listener| (listener, port));
                    }
                    Some((listener, _)) => {
                        let request = actor.program.accept(listener);
                        actor.waits_for = Some((Doing::Accept, request));
                    }
                }
            }
            (15..22, _) => {
                if let Some((_, port)) = self.actors[index].listener {
                    self.port += 1;
                    let manner = self.manner();
                    let from = ([STRANGER, FAR][self.dice.below(2)], self.port);
                    let now = world.now();
                    let flow = world.lan().connect(now, from, port, manner);
                    self.said.insert(flow, Vec::new());
                }
            }
            (22..40, Some(stream)) if is_free => {
                let length = 1 + self
                    .dice
                    .below([10, 2_000, 65_536][self.dice.clone().below(3)]);
                let bytes = text(self.dice.word(), length);
                let actor = &mut self.actors[index];
                let request = actor.program.write(stream, &bytes);
                actor.waits_for = Some((Doing::Write(stream, bytes), request));
            }
            (40..60, Some(stream)) if is_free => {
                let most = 1 + self
                    .dice
                    .below([10, 3_000, 65_536][self.dice.clone().below(3)]);
                let actor = &mut self.actors[index];
                let request = actor.program.read(stream, most as u64);
                actor.waits_for = Some((Doing::Read(stream), request));
            }
            (60..62, Some(stream)) => self.with(index, |actor, shared| {
                actor.give_up(shared);
                let answer = actor.program.ask(FINISH, [stream, 0, 0, 0]);
                assert_eq!(answer, Ok([0; 4]));
                actor.streams.get_mut(&stream).unwrap().has_finished = true;
            }),
            (62..65, Some(stream)) => self.with(index, |actor, shared| {
                actor.give_up(shared);
                let answer = actor.program.ask(CLOSE, [stream, 0, 0, 0]);
                assert_eq!(answer, Ok([0; 4]));
                actor.streams.remove(&stream);
            }),
            (65..67, _) => self.with(index, Actor::give_up),
            (67, _) => {
                self.with(index, |actor, shared| {
                    actor.give_up(shared);
                    if let Some((listener, _)) = actor.listener.take() {
                        assert!(actor.program.ask(STOP, [listener, 0, 0, 0]).is_ok());
                    }
                });
            }
            (68, _) => {
                self.actors.remove(index).program.end();
                self.start();
            }
            (69..82, _) => {
                let flows = self.talking();
                if !flows.is_empty() {
                    let flow = flows[self.dice.below(flows.len())];
                    let length = 1 + self.dice.below(20_000);
                    let bytes = text(self.dice.word(), length);
                    self.said.get_mut(&flow).unwrap().extend(&bytes);
                    let mut lan = world.lan();
                    let peer = lan.peers.get_mut(&flow).unwrap();
                    peer.bytes.extend(&bytes);
                    peer.read();
                    if self.dice.percent(15) {
                        peer.wants_end = true;
                    }
                    lan.push(world.now(), flow);
                }
            }
            (82, _) => {
                let flows = self.talking();
                if let Some(flow) = flows.first().copied() {
                    let is_open = world.peer(flow).is_open();
                    if is_open && self.dice.percent(50) {
                        self.broken.insert(flow, true);
                        let reset = world.peer(flow).rst();
                        world.lan().send(world.now(), &reset);
                    }
                }
            }
            (83..88, _) => self.forge(),
            _ => {
                let time = [0, 1, 30, 400, 3_000][self.dice.below(5)];
                world.pass(time);
                world.take();
            }
        }
        if self.dice.percent(70) {
            world.run();
        }
        self.look();
    }

    /// Lets a stranger send a packet into a connection. He knows the addresses and ports, but not
    /// the numbers.
    fn forge(&mut self) {
        let world = self.world;
        let flows: Vec<_> = world.judge().flows.keys().copied().collect();
        if flows.is_empty() {
            return world.give(&echo(STRANGER, OWN, [1; 4], b"hello"));
        }
        let (to_port, at, port) = flows[self.dice.below(flows.len())];
        let [first, other] = [(); 2].map(|()| u32::try_from(self.dice.word() >> 32).unwrap());
        let mut peer = Peer::new(at, port, to_port, BY_HAND, first);
        peer.other_first = Some(other);
        let flags = [ACK, ACK | PSH, RST | ACK, RST][self.dice.below(4)];
        let frame = peer.pack(&peer.segment(0, flags, b"forged"));
        world.lan().send(world.now(), &frame);
    }

    /// Ends everything in the proper way, and looks whether all bytes have arrived.
    fn end(mut self) {
        let world = self.world;
        // Those that still open do it now, or not at all.
        world.pass(31_000);
        self.look();
        world.lan().trouble = Trouble::default();
        for flow in self.talking() {
            let mut lan = world.lan();
            let peer = lan.peers.get_mut(&flow).unwrap();
            peer.wants_end = true;
            peer.manner.reads = true;
            peer.read();
            lan.push(world.now(), flow);
        }
        for peer in world.lan().peers.values_mut() {
            peer.manner.reads = true;
            peer.read();
        }
        world.pass(40_000);
        for index in 0..self.actors.len() {
            self.with(index, Actor::give_up);
            let streams: Vec<_> = self.actors[index].streams.keys().copied().collect();
            for number in streams {
                // Until the end or an error.
                for _ in 0..10_000 {
                    let actor = &mut self.actors[index];
                    let request = actor.program.read(number, 65_536);
                    actor.waits_for = Some((Doing::Read(number), request));
                    for _ in 0..70 {
                        self.with(index, |actor, shared| actor.look(shared));
                        if self.actors[index].waits_for.is_none() {
                            break;
                        }
                        world.pass(1_000);
                        world.take();
                    }
                    assert!(self.actors[index].waits_for.is_none(), "nothing comes");
                    let stream = &self.actors[index].streams[&number];
                    if stream.has_read_end || stream.error.is_some() {
                        break;
                    }
                }
                let actor = &mut self.actors[index];
                let stream = actor.streams.remove(&number).unwrap();
                let flow = stream.flow.unwrap();
                actor.program.finish(number).unwrap();
                // After many losses, it waits long before it sends again.
                for _ in 0..13 {
                    world.pass(10_000);
                    if world.peer(flow).has_end || world.peer(flow).is_gone {
                        break;
                    }
                }
                let is_broken = stream.has_failed || self.broken.contains_key(&flow);
                if !is_broken {
                    let peer = world.peer(flow);
                    assert_eq!(peer.got.len(), stream.written.len(), "{flow:?}");
                    assert!(peer.got == stream.written && peer.has_end);
                }
                assert!(actor.program.close(number).is_ok());
            }
        }
        for index in 0..self.actors.len() {
            if let Some((listener, _)) = self.actors[index].listener.take() {
                let answer = self.actors[index].program.ask(STOP, [listener, 0, 0, 0]);
                assert_eq!(answer, Ok([0; 4]));
            }
        }
        // After a while, everything is free again.
        world.pass(70_000);
        let program = &self.actors[0].program;
        let other = &self.actors[1].program;
        for program in [program, other] {
            for port in 0..16 {
                program.open(FRIEND, 100 + port, ALIVE);
            }
        }
    }
}

fn play(seeds: std::ops::Range<u64>, trouble: Trouble) {
    for seed in seeds {
        let world = World::new();
        world.lan().trouble = trouble;
        world.lan().dice = Dice::new(seed + 1_000);
        let mut chaos = Chaos::new(&world, seed);
        for _ in 0..600 {
            chaos.step();
        }
        chaos.end();
    }
}

#[test]
fn on_a_good_line() {
    play(0..12, Trouble::default());
}

#[test]
fn on_a_slow_line() {
    let trouble = Trouble {
        delay: 80_000,
        ..Trouble::default()
    };
    play(100..112, trouble);
}

#[test]
fn on_a_bad_line() {
    let trouble = Trouble {
        lost: 5,
        doubled: 5,
        damaged: 3,
        delay: 30_000,
    };
    play(200..212, trouble);
}

#[test]
fn on_a_terrible_line() {
    let trouble = Trouble {
        lost: 15,
        doubled: 20,
        damaged: 5,
        delay: 200_000,
    };
    play(300..306, trouble);
}
