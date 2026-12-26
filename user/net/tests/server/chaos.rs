//! Long random sequences of everything at once: programs, strangers, a bad line, and ends of every
//! other program. Each connection has bytes of its own, so it shows if two are ever mixed up.

use std::collections::BTreeMap;
use std::net::Ipv4Addr;

use protocol::network;
use protocol::network_cards;
use protocol::{Error, streams};
use smoltcp::iface::SocketHandle;

use crate::common::{Dice, Program, Request, World, answer, pinged, stream, written};
use crate::outside::{NAMES, OWN, ROUTER, Record};

/// Returns the byte at this place of a connection, in one of the directions.
fn byte(seed: u64, place: usize) -> u8 {
    let word = (seed ^ place as u64 >> 3).wrapping_mul(0x9e37_79b9_7f4a_7c15);
    word.to_be_bytes()[place & 7]
}

fn bytes(seed: u64, from: usize, count: usize) -> Vec<u8> {
    (from..from + count)
        .map(|place| byte(seed, place))
        .collect()
}

/// Returns what a connection between these two ports carries: what `net` sends, and what the
/// router does.
fn seeds(own: u16, other: u16) -> (u64, u64) {
    let both = u64::from(own) << 20 | u64::from(other) << 40;
    (both | 1, both | 2)
}

/// The other end of a connection.
struct There {
    socket: SocketHandle,
    /// The seeds, once both ports are known.
    seeds: Option<(u64, u64)>,
    sent: usize,
    got: usize,
}

/// A connection, as its program sees it.
struct Open {
    stream: u64,
    seeds: (u64, u64),
    sent: usize,
    got: usize,
    has_finished: bool,
}

/// What a program waits for.
enum Waits {
    Connect(Request<network::Request>),
    Accept(Request<network::Request>),
    Read(Request<streams::Request>, usize),
    Write(Request<streams::Request>, usize),
    LookUp(Request<network::Request>, usize),
    Ping(Request<network::Request>, bool),
}

struct Actor {
    program: Program<'static>,
    open: Vec<Open>,
    listener: Option<u64>,
    waits: Option<Waits>,
}

struct Chaos {
    world: &'static World,
    dice: Dice,
    there: Vec<There>,
    actors: Vec<Actor>,
    /// The number of the next program.
    next: u64,
    /// The next port at the router.
    port: u16,
    /// How often each kind of thing has worked.
    worked: BTreeMap<&'static str, u64>,
}

/// The names, each with an address that shows which one it is.
const HOSTS: [&str; 4] = [
    "a.example.org",
    "b.example.org",
    "c.example.org",
    "d.example.org",
];

fn address_of(index: usize) -> Ipv4Addr {
    Ipv4Addr::new(9, 8, 7, u8::try_from(index).unwrap() + 1)
}

impl Chaos {
    fn new(seed: u64) -> Self {
        let world: &'static World = Box::leak(Box::new(World::new()));
        world.outside.borrow_mut().names = Box::new(|question| {
            let index = HOSTS.iter().position(|name| *name == question.name);
            let index = index.expect("a name that nobody has asked for");
            let address = address_of(index).octets();
            vec![question.reply(0, &[Record::Address(HOSTS[index], address)])]
        });
        Self {
            world,
            dice: Dice::new(seed),
            there: Vec::new(),
            actors: Vec::new(),
            next: 100,
            port: 1_000,
            worked: BTreeMap::new(),
        }
    }

    fn count(&mut self, what: &'static str) {
        *self.worked.entry(what).or_default() += 1;
    }

    /// One thing happens.
    fn step(&mut self) {
        match self.dice.below(40) {
            0 | 1 if self.actors.len() < 12 => {
                self.next += 1;
                self.actors.push(Actor {
                    program: self.world.program(self.next),
                    open: Vec::new(),
                    listener: None,
                    waits: None,
                });
            }
            2 if !self.actors.is_empty() => {
                let actor = self.actors.swap_remove(self.dice.index(self.actors.len()));
                self.world.end(actor.program.number);
            }
            3..=22 if !self.actors.is_empty() => {
                let index = self.dice.index(self.actors.len());
                if self.actors[index].waits.is_none() {
                    self.act(index);
                }
            }
            23..=26 => self.knock(),
            27 => self.end_something(),
            28 => self.change_line(),
            29 if self.dice.one_in(3) => {
                self.world
                    .pass([1_000, 4_000, 20_000, 70_000][self.dice.index(4)]);
            }
            _ => {
                let time = [0, 1, 1, 10, 100][self.dice.index(5)];
                self.world.pass(time);
            }
        }
        // Most of the time, everything is there.
        if self.dice.one_in(12) {
            self.repair();
        }
        self.world.run();
        self.work_there();
        for index in 0..self.actors.len() {
            self.look(index);
        }
    }

    /// Somebody outside connects.
    fn knock(&mut self) {
        self.port += 1;
        let to = 80 + u16::try_from(self.dice.below(4)).unwrap();
        let mut outside = self.world.outside.borrow_mut();
        let socket = outside.computer(ROUTER).connect((OWN, to), self.port);
        self.there.push(There {
            socket,
            seeds: Some(seeds(to, self.port)),
            sent: 0,
            got: 0,
        });
    }

    /// `clock`, `random` or the driver ends, or the cable is pulled out.
    fn end_something(&mut self) {
        let world = self.world;
        match self.dice.below(4) {
            0 if world.has_clock.get() => world.end_clock(),
            1 if world.has_random.get() => world.end_random(),
            2 => {
                let driver = world.driver.borrow_mut().take();
                if let Some(driver) = driver {
                    world.end(driver.number);
                }
            }
            3 => self.plug(false),
            _ => {}
        }
    }

    fn plug(&self, has_cable: bool) {
        if self.world.driver.borrow().is_some() {
            let cable = network_cards::Request::Cable { has_cable };
            self.world.driver().ask(cable).unwrap();
        }
    }

    /// Starts everything again that is not there.
    fn repair(&mut self) {
        let world = self.world;
        if !world.has_clock.get() {
            world.start_clock();
        }
        if !world.has_random.get() {
            world.start_random(self.dice.word());
        }
        if world.driver.borrow().is_none() {
            self.next += 1;
            world.start_driver(self.next);
        }
        self.plug(true);
    }

    fn change_line(&mut self) {
        let mut dice = Dice::new(self.dice.word());
        let mut outside = self.world.outside.borrow_mut();
        let kind = self.dice.below(3);
        outside.line = Box::new(move |_, packet| match (kind, dice.below(20)) {
            (1 | 2, 0) => vec![],
            (1, 1) => vec![packet.clone(), packet],
            (2, 1..4) => {
                let mut packet = packet;
                let index = dice.index(packet.len());
                packet[index] ^= 1 << dice.below(8);
                vec![packet]
            }
            _ => vec![packet],
        });
    }

    /// A program that does not wait does something.
    fn act(&mut self, index: usize) {
        let Self {
            actors,
            dice,
            there,
            world,
            port,
            ..
        } = self;
        let actor = &mut actors[index];
        let program = &actor.program;
        let choice = dice.below(12);
        if choice >= 4 && !actor.open.is_empty() {
            let place = dice.index(actor.open.len());
            let open = &mut actor.open[place];
            actor.waits = match choice {
                4..=6 => Some(Waits::Read(
                    program.read(open.stream, 1 + dice.below(65_536)),
                    place,
                )),
                7..=9 => {
                    let most = [10, 3_000, 65_536][dice.index(3)];
                    let count = 1 + dice.index(most);
                    let bytes = bytes(open.seeds.0, open.sent, count);
                    Some(Waits::Write(program.write(open.stream, &bytes), place))
                }
                10 => {
                    program.finish(open.stream).unwrap();
                    open.has_finished = true;
                    None
                }
                _ => {
                    program.close(open.stream).unwrap();
                    actor.open.swap_remove(place);
                    None
                }
            };
            return;
        }
        actor.waits = match choice % 6 {
            0 | 1 => {
                *port += 1;
                let mut outside = world.outside.borrow_mut();
                // Sometimes nobody listens there.
                if !dice.one_in(6) {
                    there.push(There {
                        socket: outside.computer(ROUTER).listen(*port),
                        seeds: None,
                        sent: 0,
                        got: 0,
                    });
                }
                drop(outside);
                Some(Waits::Connect(program.connect((ROUTER, *port))))
            }
            2 => match actor.listener {
                None => {
                    let at = 80 + u16::try_from(dice.below(4)).unwrap();
                    match program.listen(at) {
                        Ok(listener) => actor.listener = Some(listener),
                        Err(error) => assert!(
                            matches!(error, Error::AlreadyExists | Error::LimitReached),
                            "{error:?}"
                        ),
                    }
                    None
                }
                Some(listener) if dice.one_in(5) => {
                    program.stop_listening(listener).unwrap();
                    actor.listener = None;
                    None
                }
                Some(listener) => Some(Waits::Accept(program.accept(listener))),
            },
            3 => {
                let name = dice.index(HOSTS.len());
                Some(Waits::LookUp(program.look_up(HOSTS[name]), name))
            }
            4 => {
                let is_there = dice.one_in(2);
                let last = if is_there { 2 } else { 222 };
                let host = Ipv4Addr::new(10, 0, 2, last);
                let time = 1 + dice.below(3_000);
                let request = program.ping(host, dice.below(549), time);
                Some(Waits::Ping(request, is_there))
            }
            _ => {
                program.state();
                None
            }
        };
    }

    /// Looks whether a program has its answer, and whether it is the right one.
    fn look(&mut self, index: usize) {
        let Some(waits) = self.actors[index].waits.take() else {
            return;
        };
        let actor = &mut self.actors[index];
        let program = &actor.program;
        let what = match &waits {
            Waits::Connect(request) | Waits::Accept(request) => match stream(request) {
                None => None,
                Some(Err(_)) => Some("a connection that failed"),
                Some(Ok(stream)) => {
                    let ends = program.ask(network::Request::Ends { stream });
                    let Ok(network::Answer::Ends { own, other }) = ends else {
                        panic!("{ends:?}");
                    };
                    actor.open.push(Open {
                        stream,
                        seeds: seeds(own.port.get(), other.port.get()),
                        sent: 0,
                        got: 0,
                        has_finished: false,
                    });
                    Some("a connection")
                }
            },
            Waits::Read(request, place) => match program.bytes(request) {
                None => None,
                Some(Err(_)) => Some("a read that failed"),
                Some(Ok(read)) => {
                    let open = &mut actor.open[*place];
                    let expected = bytes(open.seeds.1, open.got, read.len());
                    assert!(read == expected, "bytes of somebody else");
                    open.got += read.len();
                    Some("a read")
                }
            },
            Waits::Write(request, place) => match written(request) {
                None => None,
                Some(Err(error)) => {
                    let has_finished = actor.open[*place].has_finished;
                    assert_eq!(error == Error::NotAllowed, has_finished);
                    Some("a write that failed")
                }
                Some(Ok(count)) => {
                    assert!(count > 0);
                    actor.open[*place].sent += count;
                    Some("a write")
                }
            },
            Waits::LookUp(request, name) => match program.found(request) {
                None => None,
                Some(Err(_)) => Some("a name that failed"),
                Some(Ok(found)) => {
                    assert_eq!(found, [address_of(*name)]);
                    Some("a name")
                }
            },
            Waits::Ping(request, is_there) => match pinged(request) {
                None => None,
                Some(Err(_)) => Some("a ping that failed"),
                Some(Ok(_)) => {
                    assert!(is_there);
                    Some("a ping")
                }
            },
        };
        match what {
            None => actor.waits = Some(waits),
            Some(what) => self.count(what),
        }
    }

    /// The router reads, writes and ends its connections.
    fn work_there(&mut self) {
        let Self {
            world, dice, there, ..
        } = self;
        let mut outside = world.outside.borrow_mut();
        let router = outside.computer(ROUTER);
        for there in there {
            let socket = router.tcp(there.socket);
            if there.seeds.is_none()
                && let (Some(own), Some(other)) =
                    (socket.remote_endpoint(), socket.local_endpoint())
            {
                there.seeds = Some(seeds(own.port, other.port));
            }
            let Some(seeds) = there.seeds else {
                continue;
            };
            if socket.may_send() && dice.one_in(4) {
                let most = [20, 20_000][dice.index(2)];
                let count = 1 + dice.index(most);
                there.sent += router.send(there.socket, &bytes(seeds.1, there.sent, count));
            }
            if dice.one_in(2) {
                let got = router.receive(there.socket);
                let expected = bytes(seeds.0, there.got, got.len());
                assert!(got == expected, "other bytes have arrived");
                there.got += got.len();
            }
            let socket = router.tcp(there.socket);
            match dice.below(200) {
                0 | 1 => socket.close(),
                2 => socket.abort(),
                _ => {}
            }
        }
    }

    /// Repairs everything, and makes sure that nothing is left behind.
    fn finish(mut self) -> BTreeMap<&'static str, u64> {
        let world = self.world;
        world.outside.borrow_mut().line = Box::new(|_, packet| vec![packet]);
        self.repair();
        world.state();
        world.pass(100_000);
        for index in 0..self.actors.len() {
            self.look(index);
            // Only these can wait without a limit.
            let waits = &self.actors[index].waits;
            assert!(matches!(
                waits,
                None | Some(Waits::Accept(_) | Waits::Read(..) | Waits::Write(..))
            ));
        }
        for actor in &self.actors {
            world.end(actor.program.number);
        }
        world.pass(150_000);

        // Every limit is as far away as at the start.
        let programs: Vec<_> = (1..=31).map(|one| world.program(10_000 + one)).collect();
        for program in &programs {
            program.buffer();
        }
        for index in 0..32 {
            world.outside.borrow_mut().computer(NAMES[0]).listen(90);
            assert!(programs[index / 16].connected((NAMES[0], 90)).is_ok());
        }
        for (index, at) in (2..4).zip(100..) {
            programs[index].listen(at).unwrap();
            programs[index].listen(at + 10).unwrap();
        }
        let names = programs[..8].iter().map(|one| one.look_up(HOSTS[0]));
        let names: Vec<_> = names.collect();
        assert!(names.iter().all(|one| answer(one).is_none()));
        let nobody = Ipv4Addr::new(10, 0, 2, 222);
        let pings = programs[8..16].iter().map(|one| one.ping(nobody, 1, 100));
        let pings: Vec<_> = pings.collect();
        assert!(pings.iter().all(|one| answer(one).is_none()));
        world.run();
        assert!(names.iter().all(|one| answer(one).unwrap().is_ok()));
        self.worked
    }
}

#[test]
fn everything_at_once() {
    let mut all = BTreeMap::new();
    for seed in 0..25 {
        let result = std::panic::catch_unwind(|| {
            let mut chaos = Chaos::new(seed);
            for _ in 0..600 {
                chaos.step();
            }
            chaos.finish()
        });
        let Ok(worked) = result else {
            panic!("run {seed} has failed");
        };
        for (what, count) in worked {
            *all.entry(what).or_insert(0) += count;
        }
    }
    // The sequences are worth nothing if most of it never happens.
    for what in ["a connection", "a read", "a write", "a name", "a ping"] {
        assert!(all.get(what).is_some_and(|count| *count > 100), "{all:?}");
    }
}
