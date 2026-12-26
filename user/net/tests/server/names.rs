//! Names, also from servers that lie.

use std::cell::RefCell;
use std::collections::BTreeSet;
use std::net::Ipv4Addr;
use std::rc::Rc;

use protocol::network::{NO_ANSWER, NO_NETWORK, TIMED_OUT};
use protocol::{Argument, Error};

use crate::common::{DRIVER, Dice, SECOND, World, answer};
use crate::outside::{NAMES, Question, ROUTER, Record, Reply, good};

const FOUND: [u8; 4] = [93, 184, 216, 34];

fn address() -> Vec<Ipv4Addr> {
    vec![FOUND.into()]
}

/// Asks for `example.org`, and returns the result.
fn ask(
    script: impl FnMut(&Question) -> Vec<Reply> + 'static,
) -> (Result<Vec<Ipv4Addr>, Error>, World) {
    let world = World::new();
    world.outside.borrow_mut().names = Box::new(script);
    let program = world.program(20);
    let request = program.look_up("example.org");
    world.pass(10 * SECOND + 1);
    let result = program.found(&request).expect("it still waits");
    (result, world)
}

/// Returns a right answer.
fn right(question: &Question) -> Reply {
    question.reply(0, &[Record::Address("example.org", FOUND)])
}

#[test]
fn a_name_has_addresses() {
    let world = World::new();
    world.outside.borrow_mut().names = Box::new(|question| {
        let one = |last| Record::Address("example.org", [1, 2, 3, last]);
        vec![question.reply(0, &[one(1), one(2), one(3), one(4), one(5)])]
    });
    let program = world.limited(20, &["network"]);
    for name in ["example.org", "example.org.", "EXAMPLE.org"] {
        let request = program.look_up(name);
        world.run();
        let found = program.found(&request).unwrap().unwrap();
        let expected: Vec<Ipv4Addr> = (1..5).map(|last| [1, 2, 3, last].into()).collect();
        assert_eq!(found, expected, "{name}");
    }
}

#[test]
fn an_address_is_its_own_answer() {
    let world = World::alone();
    let program = world.program(20);
    for name in ["10.0.2.2", "10.0.2.2."] {
        let request = program.look_up(name);
        assert_eq!(program.found(&request), Some(Ok(vec![ROUTER])));
    }
    // This looks like one, but is a name.
    let request = program.look_up("10.0.2.256");
    assert_eq!(program.found(&request), Some(Err(NO_NETWORK)));
}

#[test]
fn a_name_can_stand_for_another_one() {
    let (result, _) = ask(|question| {
        vec![question.reply(
            0,
            &[
                Record::Address("cdn.example.net", FOUND),
                Record::Other("example.org"),
                Record::Alias("www.example.net", "cdn.example.net"),
                Record::Address("evil.example.net", [6, 6, 6, 6]),
                Record::Alias("Example.org", "www.example.net"),
            ],
        )]
    });
    assert_eq!(result, Ok(address()));
    // In a circle, or to one that is not there.
    for other in ["example.org", "example.com"] {
        let (result, _) =
            ask(move |question| vec![question.reply(0, &[Record::Alias("example.org", other)])]);
        assert_eq!(result, Err(Error::NotFound));
    }
}

#[test]
fn there_is_no_such_name() {
    for code in [0, 3] {
        let (result, world) = ask(move |question| vec![question.reply(code, &[])]);
        assert_eq!(result, Err(Error::NotFound));
        assert_eq!(world.outside.borrow().questions.len(), 1);
    }
}

#[test]
fn the_next_server_is_asked_at_once_after_a_refusal() {
    let (result, world) = ask(|question| {
        vec![if question.server == NAMES[2] {
            right(question)
        } else {
            question.reply(5, &[])
        }]
    });
    assert_eq!(result, Ok(address()));
    let questions = &world.outside.borrow().questions;
    let servers: Vec<_> = questions.iter().map(|one| one.server).collect();
    assert_eq!(servers, NAMES);
    assert!(questions.iter().all(|one| one.at == questions[0].at));

    let (result, world) = ask(|question| vec![question.reply(2, &[])]);
    assert_eq!(result, Err(NO_ANSWER));
    assert_eq!(world.outside.borrow().questions.len(), 3);
}

#[test]
fn each_server_has_two_seconds() {
    let (result, world) = ask(|_| vec![]);
    assert_eq!(result, Err(TIMED_OUT));
    let questions = &world.outside.borrow().questions;
    let servers: Vec<_> = questions.iter().map(|one| one.server).collect();
    assert_eq!(servers, [NAMES[0], NAMES[1], NAMES[2], NAMES[0], NAMES[1]]);
    let times: Vec<_> = questions.iter().map(|one| one.at / 1_000_000).collect();
    assert_eq!(times, [0, 2, 4, 6, 8]);
    // Nobody can work out the next one.
    let numbers: BTreeSet<_> = questions.iter().map(|one| one.number).collect();
    let ports: BTreeSet<_> = questions.iter().map(|one| one.from.1).collect();
    assert_eq!((numbers.len(), ports.len()), (5, 5));
    assert!(ports.iter().all(|port| *port >= 49_152));
}

#[test]
fn a_wrong_answer_does_not_count() {
    type Change = fn(&Question, Reply) -> Reply;
    let evil: [Change; 9] = [
        |_, mut reply| {
            reply.text[0] ^= 1;
            reply
        },
        |_, mut reply| {
            reply.from.0 = ROUTER;
            reply
        },
        |_, mut reply| {
            reply.from.1 = 54;
            reply
        },
        |_, mut reply| {
            reply.port ^= 1;
            reply
        },
        // Another name was asked for.
        |_, mut reply| {
            reply.text[13] = b'f';
            reply
        },
        // Another kind of record.
        |_, mut reply| {
            reply.text[26] = 2;
            reply
        },
        // This is a question.
        |_, mut reply| {
            reply.text[2] &= 0x7f;
            reply
        },
        |_, mut reply| {
            reply.text.truncate(40);
            reply
        },
        // No question at all.
        |_, mut reply| {
            reply.text[5] = 0;
            reply
        },
    ];
    for (index, change) in evil.into_iter().enumerate() {
        let (result, world) = ask(move |question| {
            let lie = question.reply(0, &[Record::Address("example.org", [6, 6, 6, 6])]);
            let lie = change(question, lie);
            vec![lie.clone(), lie, right(question)]
        });
        assert_eq!(result, Ok(address()), "lie {index}");
        assert_eq!(world.outside.borrow().questions.len(), 1, "lie {index}");
    }
}

#[test]
fn a_late_answer_of_an_earlier_server_does_not_count() {
    let late = Rc::new(RefCell::new(None));
    let (result, _) = ask(move |question| {
        let first = late.borrow_mut().replace(right(question));
        first.map_or(vec![], |first| vec![first, question.reply(3, &[])])
    });
    assert_eq!(result, Err(Error::NotFound));
}

#[test]
fn an_answer_that_was_cut_off() {
    let cut = |question: &Question, records: &[Record]| {
        let mut reply = question.reply(0, records);
        reply.text[2] |= 2;
        reply
    };
    // What is there counts.
    let (result, _) =
        ask(move |question| vec![cut(question, &[Record::Address("example.org", FOUND)])]);
    assert_eq!(result, Ok(address()));
    let (result, _) = ask(move |question| vec![cut(question, &[])]);
    assert_eq!(result, Err(NO_ANSWER));
}

#[test]
fn damaged_answers_do_no_harm() {
    let mut dice = Dice::new(3);
    for _ in 0..40 {
        let seed = dice.word();
        let (_, _) = ask(move |question| {
            let mut dice = Dice::new(seed);
            let replies = (0..30).map(|_| {
                let names = ["example.org", "a.example.org", "b"];
                let records: Vec<_> = (0..dice.below(5))
                    .map(|_| match dice.below(3) {
                        0 => Record::Alias(names[dice.index(3)], names[dice.index(3)]),
                        1 => Record::Other(names[dice.index(3)]),
                        _ => Record::Address(names[dice.index(3)], [6; 4]),
                    })
                    .collect();
                let mut reply = question.reply(0, &records);
                for _ in 0..dice.below(5) {
                    // The header and the question stay, so that it gets as far as possible.
                    let index = dice.index(reply.text.len());
                    let byte = dice.word().to_le_bytes()[0];
                    if index >= 6 {
                        reply.text[index] = [0xc0, 12, 0xff, 0, byte][dice.index(5)];
                    }
                }
                reply
            });
            replies.collect()
        });
    }
}

#[test]
fn errors_in_their_order() {
    let world = World::new();
    let word = Err(Error::InvalidArgument(Argument::Word1));
    let request = |length| protocol::network::Request::LookUp { length };
    let stranger = world.limited(21, &["network-listen"]);
    assert_eq!(stranger.ask(request(3)), Err(Error::NotAllowed));
    let program = world.program(20);
    assert_eq!(program.ask(request(3)), Err(Error::NotAllowed));
    let buffer = program.buffer();
    let long = "a.".repeat(127);
    for wrong in ["a b", "a..b", ".", ".a", "-\u{0}", &"a".repeat(64), "ü.de"] {
        assert_eq!(
            program.found(&program.look_up(wrong)),
            Some(word.clone()),
            "{wrong}"
        );
    }
    // The longest name, and its dot.
    let request = program.look_up(&long);
    world.run();
    assert_eq!(program.found(&request), Some(Err(Error::NotFound)));
    let asked = world
        .outside
        .borrow()
        .questions
        .last()
        .unwrap()
        .name
        .clone();
    assert_eq!(asked, long.trim_end_matches('.'));
    drop(buffer);
}

#[test]
fn eight_programs_can_wait_for_a_name() {
    let world = World::new();
    world.outside.borrow_mut().names = Box::new(|_| vec![]);
    let programs: Vec<_> = (20..29).map(|number| world.program(number)).collect();
    let requests: Vec<_> = programs
        .iter()
        .map(|one| one.look_up("example.org"))
        .collect();
    assert!(requests[..8].iter().all(|one| answer(one).is_none()));
    assert_eq!(
        programs[8].found(&requests[8]),
        Some(Err(Error::LimitReached))
    );
    // An address needs no place.
    let request = programs[8].look_up("1.2.3.4");
    assert!(programs[8].found(&request).unwrap().is_ok());
    // Each one gets its own answer.
    world.run();
    let questions = world.outside.borrow().questions.clone();
    assert_eq!(questions.len(), 8);
    world.end(20);
    let request = programs[8].look_up("example.org");
    assert_eq!(answer(&request), None);
}

#[test]
fn a_network_without_name_servers() {
    let world = World::without_card();
    world.outside.borrow_mut().dhcp = Box::new(|asked| {
        let mut told = good(asked);
        told.names = vec![];
        vec![told.packet()]
    });
    world.start_driver(DRIVER);
    world.run();
    let program = world.program(20);
    let request = program.look_up("example.org");
    assert_eq!(program.found(&request), Some(Err(NO_NETWORK)));
}

#[test]
fn the_network_goes_while_a_program_waits() {
    let world = World::new();
    world.outside.borrow_mut().names = Box::new(|_| vec![]);
    let program = world.program(20);
    let request = program.look_up("example.org");
    world.pass(SECOND);
    world.end(DRIVER);
    assert_eq!(program.found(&request), Some(Err(NO_NETWORK)));
}
