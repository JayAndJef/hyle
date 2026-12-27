//! Names, also from servers that lie or are silent.

use std::cell::RefCell;
use std::net::Ipv4Addr;
use std::rc::Rc;

use crate::judge::{Asked, FIRST_PORT};
use crate::lan::{Dice, FRIEND, NAMES, OWN, Offer, udp};
use crate::wire::{Body, Question, Reply, name_bytes};
use crate::world::{
    LIMIT, LOOK_UP, NO_ANSWER, NO_NETWORK, NOT_ALLOWED, NOT_FOUND, Program, Request, TIMED_OUT,
    World, wrong,
};

const HOST: &str = "example.org";
const ANSWER: Ipv4Addr = Ipv4Addr::new(93, 184, 216, 34);

/// Name servers of which nobody answers by himself.
fn quiet() -> World {
    World::new()
}

fn last(world: &World) -> Asked {
    world.judge().asked.last().unwrap().clone()
}

fn reply(world: &World, asked: &Asked, reply: &Reply) {
    world.give(&udp((asked.server, 53), (OWN, asked.port), reply.bytes()));
}

/// Asks for the usual name, and lets the first server get the question.
fn ask(program: &Program<'_>) -> Request {
    let request = program.look_up(HOST);
    program.world.run();
    assert!(request.waits());
    request
}

#[test]
fn addresses_in_their_order() {
    let world = World::new();
    let all: Vec<_> = (1..=6).map(|last| Ipv4Addr::new(1, 2, 3, last)).collect();
    for count in 1..=6 {
        let addresses = all[..count].to_vec();
        world.lan().names = Some(Box::new(move |_, question| {
            vec![Reply::new(question, &addresses)]
        }));
        let program = world.program(20);
        let request = program.look_up(HOST);
        world.run();
        assert_eq!(program.found(&request), Ok(all[..count.min(4)].to_vec()));
    }
    // It keeps nothing for later.
    assert_eq!(world.judge().asked.len(), 6);
    assert!(
        world
            .judge()
            .asked
            .iter()
            .all(|asked| asked.server == NAMES[0])
    );
}

#[test]
fn an_address_is_a_name() {
    let world = World::alone();
    let program = world.program(20);
    for address in ["10.0.2.2", "255.255.255.255", "1.2.3.4"] {
        let request = program.look_up(address);
        assert_eq!(program.found(&request), Ok(vec![address.parse().unwrap()]));
    }
    let world = World::new();
    let program = world.program(20);
    let request = program.look_up("10.0.2.2");
    assert_eq!(
        program.found(&request),
        Ok(vec![Ipv4Addr::new(10, 0, 2, 2)])
    );
    world.run();
    assert!(world.judge().asked.is_empty(), "it asks nobody");
}

#[test]
fn which_names_there_are() {
    let world = quiet();
    let program = world.program(20);
    let long = "a".repeat(63);
    // Three parts with 63 characters, and one with 61: 253 together.
    let longest = [&long[..], &long, &long, &long[..61]].join(".");
    assert_eq!(longest.len(), 253);
    let right = [
        "a".into(),
        "example.org".into(),
        "example.org.".into(),
        "ExAmPlE.ORG".into(),
        "_a-b.-.x_".into(),
        "0.example".into(),
        long.clone(),
        longest.clone(),
        format!("{longest}."),
    ];
    for name in right {
        let request = program.look_up(&name);
        assert!(request.waits(), "{name}");
        world.run();
        let plain = name.strip_suffix('.').unwrap_or(&name);
        assert_eq!(last(&world).question.name, plain);
    }
    let count = world.judge().asked.len();
    let false_ones = [
        ".".into(),
        "..".into(),
        ".a".into(),
        "a..b".into(),
        "a..".into(),
        "a b".into(),
        "a\0".into(),
        "ä".into(),
        "a/b".into(),
        "a:80".into(),
        "*.a".into(),
        format!("{long}a"),
        format!("b.{long}a.c"),
        format!("{longest}a"),
    ];
    for name in false_ones {
        let request = program.look_up(&name);
        assert_eq!(request.now(), Err(wrong(1)), "{name}");
    }
    world.run();
    assert_eq!(world.judge().asked.len(), count);
}

#[test]
fn errors_in_their_order() {
    let world = World::without_card();
    let program = world.program(20);
    let length = |length| program.ask(LOOK_UP, [length, 0, 0, 0]);
    // The length counts before the buffer.
    for wrong_one in [0, 255, u64::MAX] {
        assert_eq!(length(wrong_one), Err(wrong(1)));
    }
    assert_eq!(length(254), Err(NOT_ALLOWED), "no buffer");
    program.buffer();
    assert_eq!(length(254), Err(wrong(1)), "only zeros");
    let other = world.limited(21, &["network-listen"]);
    other.buffer();
    assert_eq!(other.look_up("a b").now(), Err(NOT_ALLOWED));
    assert_eq!(other.ask(LOOK_UP, [0; 4]), Err(wrong(1)));
    assert_eq!(program.look_up(HOST).now(), Err(NO_NETWORK));
}

#[test]
fn no_name_server() {
    let world = World::with(|lan| lan.offer.name_servers.clear());
    let program = world.program(20);
    assert_eq!(program.look_up(HOST).now(), Err(NO_NETWORK));
}

#[test]
fn eight_questions_at_once() {
    let world = quiet();
    let programs: Vec<_> = (20..29).map(|number| world.program(number)).collect();
    let requests: Vec<_> = programs[..8]
        .iter()
        .enumerate()
        .map(|(index, program)| program.look_up(&format!("host-{index}.example")))
        .collect();
    let ninth = &programs[8];
    assert_eq!(ninth.look_up(HOST).now(), Err(LIMIT));
    assert_eq!(ninth.look_up("a b").now(), Err(wrong(1)), "counts before");
    world.run();
    let asked = world.judge().asked.clone();
    assert_eq!(asked.len(), 8);
    // The answers come in another order, and each one goes to the right program.
    for asked in asked.iter().rev() {
        let index: u8 = asked.question.name[5..6].parse().unwrap();
        let address = Ipv4Addr::new(5, 5, 5, index);
        reply(&world, asked, &Reply::new(&asked.question, &[address]));
    }
    for (index, (program, request)) in (0..).zip(programs.iter().zip(&requests)) {
        assert_eq!(
            program.found(request),
            Ok(vec![Ipv4Addr::new(5, 5, 5, index)])
        );
    }
    assert!(ninth.look_up(HOST).waits());
}

#[test]
fn one_server_after_the_other() {
    let world = quiet();
    let program = world.program(20);
    let begin = world.now();
    let request = ask(&program);
    world.pass(9_990);
    assert!(request.waits(), "10 seconds are not over");
    world.pass(20);
    assert_eq!(request.now(), Err(TIMED_OUT));
    let asked = world.judge().asked.clone();
    let servers: Vec<_> = asked.iter().map(|asked| asked.server).collect();
    let order = [NAMES[0], NAMES[1], NAMES[2], NAMES[0], NAMES[1]];
    assert_eq!(servers, order);
    for (index, asked) in (0..).zip(&asked) {
        let right = begin + 2_000_000 * index;
        assert!((right..right + 20_000).contains(&asked.at), "{asked:?}");
    }
    world.pass(20_000);
    assert_eq!(world.judge().asked.len(), 5, "it asks for nobody");
}

#[test]
fn only_the_first_three_servers() {
    let mut offer = Offer::new();
    offer.name_servers.push(FRIEND);
    offer.name_servers.push(Ipv4Addr::new(8, 8, 8, 8));
    let world = World::with(|lan| lan.offer = offer);
    let program = world.program(20);
    let request = ask(&program);
    world.pass(11_000);
    assert_eq!(request.now(), Err(TIMED_OUT));
    // The judge knows the first three.
    assert_eq!(world.judge().asked[3].server, NAMES[0]);
}

#[test]
fn one_server_alone() {
    let world = World::with(|lan| lan.offer.name_servers.truncate(1));
    let program = world.program(20);
    let request = ask(&program);
    world.pass(8_500);
    let asked = last(&world);
    assert_eq!(world.judge().asked.len(), 5);
    reply(&world, &asked, &Reply::new(&asked.question, &[ANSWER]));
    assert_eq!(program.found(&request), Ok(vec![ANSWER]));
}

#[test]
fn there_is_no_such_name() {
    let no_address = |question: &Question| {
        let mut reply = Reply::new(question, &[]);
        // Something else than an address.
        reply
            .answers
            .push((HOST.into(), 16, 1, b"\x04text".to_vec()));
        reply
    };
    let replies: [&dyn Fn(&Question) -> Reply; 3] = [
        &|question| Reply::error(question, 3),
        &|question| Reply::new(question, &[]),
        &no_address,
    ];
    for make in replies {
        let world = quiet();
        let program = world.program(20);
        let request = ask(&program);
        let asked = last(&world);
        reply(&world, &asked, &make(&asked.question));
        assert_eq!(request.now(), Err(NOT_FOUND));
        world.pass(5_000);
        assert_eq!(world.judge().asked.len(), 1, "it asks no other one");
    }
}

#[test]
fn servers_that_cannot_answer() {
    for error in [2, 5] {
        let world = quiet();
        world.lan().names = Some(Box::new(move |server, question| {
            vec![if server == NAMES[2] {
                Reply::new(question, &[ANSWER])
            } else {
                Reply::error(question, error)
            }]
        }));
        let program = world.program(20);
        let request = program.look_up(HOST);
        world.run();
        // All of this has taken no time.
        assert_eq!(program.found(&request), Ok(vec![ANSWER]));
        world.lan().names = Some(Box::new(move |_, question| {
            vec![Reply::error(question, error)]
        }));
        let request = program.look_up(HOST);
        world.run();
        assert_eq!(request.now(), Err(NO_ANSWER));
        assert_eq!(world.judge().asked.len(), 6);
    }
}

#[test]
fn some_refuse_and_some_are_silent() {
    let world = quiet();
    world.lan().names = Some(Box::new(|server, question| {
        if server == NAMES[1] {
            Vec::new()
        } else {
            vec![Reply::error(question, 5)]
        }
    }));
    let program = world.program(20);
    let begin = world.now();
    let request = ask(&program);
    // The second one is silent, so not all have answered like this.
    world.pass(9_990);
    assert!(request.waits() || request.now() == Err(NO_ANSWER));
    let asked = world.judge().asked.clone();
    assert_eq!((asked[0].at, asked[1].at), (begin, begin));
    assert!((2_000_000..2_020_000).contains(&(asked[2].at - begin)));
    world.pass(20);
    assert!(matches!(request.now(), Err(TIMED_OUT | NO_ANSWER)));
}

/// Changes a right answer in one way, and returns what comes of it.
fn drops(change: impl Fn(&World, &Asked, &mut Reply) -> Option<(Ipv4Addr, u16, u16)>) {
    let world = quiet();
    let program = world.program(20);
    let request = ask(&program);
    let asked = last(&world);
    let lie = Ipv4Addr::new(6, 6, 6, 6);
    let mut wrong = Reply::new(&asked.question, &[lie]);
    let way = change(&world, &asked, &mut wrong);
    let (server, from, to) = way.unwrap_or((asked.server, 53, asked.port));
    world.give(&udp((server, from), (OWN, to), wrong.bytes()));
    assert!(request.waits(), "{wrong:?}");
    // It goes on waiting for this server.
    assert_eq!(world.judge().asked.len(), 1);
    reply(&world, &asked, &Reply::new(&asked.question, &[ANSWER]));
    assert_eq!(program.found(&request), Ok(vec![ANSWER]));
}

#[test]
fn answers_that_do_not_belong_to_the_question() {
    drops(|_, asked, reply| {
        reply.number = asked.question.number ^ 1;
        None
    });
    drops(|_, asked, reply| {
        reply.number = asked.question.number.swap_bytes() ^ 0x100;
        None
    });
    drops(|_, asked, _| Some((FRIEND, 53, asked.port)));
    drops(|_, asked, _| Some((NAMES[1], 53, asked.port)));
    drops(|_, asked, _| Some((asked.server, 54, asked.port)));
    drops(|_, asked, _| Some((asked.server, 53, asked.port ^ 1)));
    drops(|_, _, reply| {
        reply.questions[0].0 = "example.com".into();
        None
    });
    drops(|_, _, reply| {
        reply.questions[0].0 = "www.example.org".into();
        None
    });
    // A question for something else than an address, or in another class.
    drops(|_, _, reply| {
        reply.questions[0].1 = 28;
        None
    });
    drops(|_, _, reply| {
        reply.questions[0].2 = 3;
        None
    });
    drops(|_, _, reply| {
        reply.questions.clear();
        None
    });
    drops(|_, _, reply| {
        let more = reply.questions[0].clone();
        reply.questions.push(more);
        None
    });
    // It is a question itself.
    drops(|_, _, reply| {
        reply.flags = 0x0100;
        None
    });
    // An error counts only if it belongs to the question.
    for error in [2, 3, 5] {
        drops(|_, asked, reply| {
            *reply = Reply::error(&asked.question, error);
            reply.number ^= 0x8000;
            None
        });
    }
}

#[test]
fn an_answer_with_a_wrong_checksum() {
    let world = quiet();
    let program = world.program(20);
    let request = ask(&program);
    let asked = last(&world);
    let right = udp(
        (asked.server, 53),
        (OWN, asked.port),
        Reply::new(&asked.question, &[ANSWER]).bytes(),
    );
    let bytes = right.bytes();
    for place in [14 + 20 + 6, bytes.len() - 1, 14 + 10] {
        let mut damaged = bytes.clone();
        damaged[place] ^= 4;
        world.give_bytes(&damaged);
        assert!(request.waits(), "byte {place}");
    }
    world.give_bytes(&bytes);
    assert_eq!(program.found(&request), Ok(vec![ANSWER]));
}

#[test]
fn capital_letters() {
    let world = quiet();
    let program = world.program(20);
    let request = program.look_up("Example.ORG");
    world.run();
    let asked = last(&world);
    let mut answer = Reply::new(&asked.question, &[ANSWER]);
    answer.questions[0].0 = "eXAMPLE.org".into();
    answer.answers[0].0 = "EXAMPLE.ORG".into();
    reply(&world, &asked, &answer);
    assert_eq!(program.found(&request), Ok(vec![ANSWER]));
}

fn alias(from: &str, to: &str) -> (String, u16, u16, Vec<u8>) {
    (from.into(), 5, 1, name_bytes(to))
}

fn address(name: &str, last: u8) -> (String, u16, u16, Vec<u8>) {
    (name.into(), 1, 1, vec![7, 7, 7, last])
}

#[test]
fn a_name_that_stands_for_another_one() {
    let found = |answers: Vec<(String, u16, u16, Vec<u8>)>| {
        let world = quiet();
        let program = world.program(20);
        let request = ask(&program);
        let asked = last(&world);
        let mut answer = Reply::new(&asked.question, &[]);
        answer.answers = answers;
        reply(&world, &asked, &answer);
        program.found(&request)
    };
    let seven = |last| Ipv4Addr::new(7, 7, 7, last);
    let one = found(vec![alias(HOST, "b.example"), address("B.example", 1)]);
    assert_eq!(one, Ok(vec![seven(1)]));
    let three = found(vec![
        alias(HOST, "b.example"),
        alias("b.example", "c.example"),
        alias("c.example", "d.example"),
        address("d.example", 1),
        address("d.example", 2),
    ]);
    assert_eq!(three, Ok(vec![seven(1), seven(2)]));
    // The address of a name that nobody has asked for does not count.
    let other = found(vec![address("b.example", 3), address(HOST, 1)]);
    assert_eq!(other, Ok(vec![seven(1)]));
    let nothing = found(vec![address("b.example", 3)]);
    assert_eq!(nothing, Err(NOT_FOUND));
    let elsewhere = found(vec![alias(HOST, "b.example"), address("c.example", 3)]);
    assert_eq!(elsewhere, Err(NOT_FOUND));
    // The one it stands for has no address there.
    assert_eq!(found(vec![alias(HOST, "b.example")]), Err(NOT_FOUND));
    // It must not run in a circle.
    let circle = found(vec![alias(HOST, "b.example"), alias("b.example", HOST)]);
    assert_eq!(circle, Err(NOT_FOUND));
    let own = found(vec![alias(HOST, HOST)]);
    assert_eq!(own, Err(NOT_FOUND));
}

#[test]
fn the_short_form_of_names() {
    let world = quiet();
    let program = world.program(20);
    let request = ask(&program);
    let asked = last(&world);
    let mut bytes = Reply::new(&asked.question, &[]).bytes();
    bytes[7] = 2;
    // The name is at 12, and its last part at 20.
    bytes.extend([0xc0, 12, 0, 5, 0, 1, 0, 0, 0, 9, 0, 4, 1, b'b', 0xc0, 20]);
    let alias = u8::try_from(bytes.len() - 4).unwrap();
    bytes.extend([0xc0, alias, 0, 1, 0, 1, 0, 0, 0, 9, 0, 4, 4, 3, 2, 1]);
    world.give(&udp((asked.server, 53), (OWN, asked.port), bytes));
    assert_eq!(program.found(&request), Ok(vec![Ipv4Addr::new(4, 3, 2, 1)]));
}

#[test]
fn names_that_point_in_circles() {
    let world = quiet();
    let program = world.program(20);
    let request = ask(&program);
    let asked = last(&world);
    let right = Reply::new(&asked.question, &[]).bytes();
    for (pointer, target) in [(0xc0, 25), (0xc0, 29), (0xff, 0xff), (0x80, 1), (0x40, 1)] {
        for place in [12, 29] {
            let mut bytes = right.clone();
            bytes[7] = 1;
            bytes.extend([0xc0, 29, 0, 1, 0, 1, 0, 0, 0, 9, 0, 4, 6, 6, 6, 6]);
            bytes[place] = pointer;
            bytes[place + 1] = target;
            world.give(&udp((asked.server, 53), (OWN, asked.port), bytes));
        }
    }
    // Nobody believes such an address.
    let answer = request.answer();
    assert!(
        answer.is_none() || answer == Some(Err(NOT_FOUND)),
        "{answer:?}"
    );
}

#[test]
fn damaged_answers() {
    let mut dice = Dice::new(5);
    let world = quiet();
    for round in 0..1_500_u32 {
        let program = world.program(20 + u64::from(round % 3));
        let request = ask(&program);
        let asked = last(&world);
        let mut answer = Reply::new(&asked.question, &[ANSWER, FRIEND]);
        answer.answers.insert(0, alias(HOST, "b.example"));
        answer.answers.push(address("b.example", 9));
        let mut bytes = answer.bytes();
        match dice.below(3) {
            0 => bytes.truncate(2 + dice.below(bytes.len() - 2)),
            1 => {
                for _ in 0..=dice.below(5) {
                    let place = 2 + dice.below(bytes.len() - 2);
                    bytes[place] = dice.word().to_be_bytes()[0];
                }
            }
            _ => {
                let more = dice.below(900);
                bytes.extend((0..more).map(|_| dice.word().to_be_bytes()[0]));
                bytes[7] = dice.word().to_be_bytes()[0];
            }
        }
        world.give(&udp((asked.server, 53), (OWN, asked.port), bytes));
        if let Some(answer) = request.answer() {
            let count = answer.map_or(1, |words| words[0]);
            assert!((1..=4).contains(&count));
        }
        // The next request of this program ends this one.
        if round % 100 == 0 {
            world.pass(12_000);
        }
    }
}

#[test]
fn each_question_has_a_number_and_a_port_of_its_own() {
    let world = quiet();
    let program = world.program(20);
    let requests = Rc::new(RefCell::new(0));
    let before = world.draws.get();
    for _ in 0..40 {
        let request = ask(&program);
        world.pass(11_000);
        assert_eq!(request.now(), Err(TIMED_OUT));
        *requests.borrow_mut() += 1;
    }
    let asked = world.judge().asked.clone();
    assert_eq!(asked.len(), 200);
    assert!(world.draws.get() - before >= 40);
    let steps = asked.windows(2).filter(|two| {
        let number = two[1].question.number.wrapping_sub(two[0].question.number);
        let port = two[1].port.wrapping_sub(two[0].port);
        (number.cast_signed().unsigned_abs() < 64) || (port.cast_signed().unsigned_abs() < 16)
    });
    assert!(steps.count() < 10, "one leads to the next");
    let mut numbers: Vec<_> = asked.iter().map(|asked| asked.question.number).collect();
    numbers.sort_unstable();
    numbers.dedup();
    assert!(numbers.len() > 190);
    let mut ports: Vec<_> = asked.iter().map(|asked| asked.port).collect();
    ports.sort_unstable();
    ports.dedup();
    assert!(ports.len() > 180);
    // They use the whole range.
    assert!(ports[0] < FIRST_PORT + 1_500 && ports[ports.len() - 1] > 64_000);
}

#[test]
fn an_answer_that_comes_too_late() {
    let world = quiet();
    let program = world.program(20);
    let request = ask(&program);
    let first = last(&world);
    world.pass(2_100);
    let second = last(&world);
    assert_eq!(second.server, NAMES[1]);
    // The page does not say whether the first server still counts. If so, the answer is right.
    reply(&world, &first, &Reply::new(&first.question, &[ANSWER]));
    if request.waits() {
        reply(&world, &second, &Reply::new(&second.question, &[ANSWER]));
    }
    assert_eq!(program.found(&request), Ok(vec![ANSWER]));
    // After the end, the port is closed, and the answer is for nobody else.
    let other = world.program(21);
    let waiting = other.look_up("other.example");
    world.run();
    reply(&world, &second, &Reply::new(&second.question, &[FRIEND]));
    assert!(waiting.waits());
}

#[test]
fn a_program_that_ends_or_asks_again() {
    let world = quiet();
    let program = world.program(20);
    let first = ask(&program);
    let asked = last(&world);
    let second = program.look_up("other.example");
    world.run();
    assert_eq!(first.now(), Err(crate::world::GONE));
    reply(&world, &asked, &Reply::new(&asked.question, &[FRIEND]));
    assert!(second.waits(), "that was the answer to another question");
    program.end();
    let count = world.judge().asked.len();
    world.pass(10_000);
    assert_eq!(world.judge().asked.len(), count, "it still asks for nobody");
    // All 8 places are free again.
    let programs: Vec<_> = (30..38).map(|number| world.program(number)).collect();
    let requests: Vec<_> = programs
        .iter()
        .map(|program| program.look_up(HOST))
        .collect();
    assert!(requests.iter().all(Request::waits));
}

#[test]
fn a_fragment_is_no_answer() {
    let world = quiet();
    let program = world.program(20);
    let request = ask(&program);
    let asked = last(&world);
    let lie = Reply::new(&asked.question, &[Ipv4Addr::new(6, 6, 6, 6)]);
    for fragment in [0x2000, 0x2008, 8] {
        let mut frame = udp((asked.server, 53), (OWN, asked.port), lie.bytes());
        let Body::Ip(ip) = &mut frame.body else {
            panic!("not IP");
        };
        ip.fragment = fragment;
        world.give(&frame);
        assert!(request.waits(), "{fragment:x}");
    }
    reply(&world, &asked, &Reply::new(&asked.question, &[ANSWER]));
    assert_eq!(program.found(&request), Ok(vec![ANSWER]));
}
