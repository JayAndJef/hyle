//! Which messages get which answers, before any operation starts.

use std::vec;

use protocol::Argument;
use protocol::memory::Access;
use protocol::programs::{Crash, Ending};

use super::fake::Arrived;
use super::*;

fn message(label: u64, words: [u64; 4]) -> Message {
    Message {
        label,
        words,
        capability: None,
    }
}

/// Sends any message and returns the answer.
fn send(world: &mut World, program: u64, label: u64, words: [u64; 4]) -> Message {
    world.handle(Badge::Request(number(program)), message(label, words), None);
    world.last[&program].0
}

#[test]
fn describe_names_the_protocol_and_its_version() {
    let mut world = World::new();
    let answer = send(&mut world, 1, 0x2_0000, [0; 4]);
    assert_eq!(answer, Message::success([2, 1, 0, 0]));
    // The memory server speaks another one, at the same Endpoint.
    let answer = send(&mut world, 1, 0x1_0000, [0; 4]);
    assert_eq!(answer, Message::success([1, 1, 0, 0]));
}

#[test]
fn other_labels_are_unknown_operations() {
    let mut world = World::new();
    let unknown = [
        0,
        1,
        0xfa17,
        0x1_0001,
        0x1_000f,
        0x1_0015,
        // There is no `buffer`.
        0x2_0001,
        0x2_000f,
        0x2_001f,
        0x3_0000,
        0x1_0002_0000,
        u64::MAX,
    ];
    for label in unknown {
        // An operation that does not exist counts before a wrong word.
        let answer = send(&mut world, 1, label, [u64::MAX; 4]);
        assert_eq!(answer, Error::UnknownOperation.encode(), "{label:#x}");
    }
}

#[test]
fn words_that_are_not_used_have_to_be_0() {
    let mut world = World::new();
    // The number of words that each operation uses, from 16 on.
    let used = [3, 4, 4, 3, 1, 1, 1, 1, 3, 3, 3, 0, 1, 0, 4];
    for (operation, used) in (0x2_0010..).zip(used) {
        for word in used..4 {
            // All other words are wrong too, but this counts first.
            let mut words = [u64::MAX; 4];
            words[used..].fill(0);
            words[word] = 1;
            let answer = send(&mut world, 1, operation, words);
            let expected = Error::InvalidArgument(Argument::Unused);
            assert_eq!(answer, expected.encode(), "{operation:#x}, word {word}");
        }
    }
}

#[test]
fn a_new_message_ends_a_kept_request() {
    let mut world = World::new();
    let child = world.spawn(1, &[(Permission::Connect, "echo")]);
    let server = world.spawn(1, &[(Permission::Offer, "echo")]);
    world.kept(1, wait(child));
    world.kept(child, connect_later("echo"));
    // One is not even a request, and one goes to the memory server.
    send(&mut world, 1, 0, [0; 4]);
    send(&mut world, child, 0x1_0014, [0; 4]);

    world.ok(server, offer("echo"));
    assert_eq!(world.answer_to(child, &connect_later("echo")), None);
    assert!(world.machine.connections.is_empty());
    assert_eq!(world.ask(child, EXIT), Some(Err(Error::Gone)));
    assert_eq!(world.answer_to(1, &wait(child)), None);
    // The result is still there.
    world.ok(1, wait(child));
}

#[test]
fn a_fault_does_not_end_a_kept_request() {
    let mut world = World::new();
    let child = world.spawn(1, &[(Permission::Connect, "echo")]);
    // Another program has asked with a borrowed capability.
    world.kept(child, connect_later("echo"));
    world.fault(child, [14, 0x5000, 0, START]);
    assert_eq!(world.answers.resumed, [child]);
    let server = world.server("echo");
    let answer = world.answer_to(child, &connect_later("echo"));
    assert!(matches!(answer, Some(Ok(Answer::ConnectLater { .. }))));
    assert_eq!(
        world.given(child),
        Some(Given::Connection {
            server,
            badge: child
        })
    );
}

#[test]
fn a_program_that_ends_gets_gone_for_its_kept_request() {
    for how in 0..3 {
        let mut world = World::new();
        let child = world.spawn(1, &[(Permission::Connect, "echo")]);
        world.kept(child, connect_later("echo"));
        match how {
            0 => assert_eq!(world.ok(1, Request::Stop { program: child }), Answer::Stop),
            1 => world.fault(child, [6, 0, 0, START]),
            _ => world.handle(Badge::Request(number(1)), EXIT.encode(), None),
        }
        let answer = world.answer_to(child, &connect_later("echo"));
        assert_eq!(answer, Some(Err(Error::Gone)));
    }
}

#[test]
fn an_ended_program_gets_gone() {
    let mut world = World::new();
    let child = world.spawn(1, &[]);
    world.handle(Badge::Request(number(child)), EXIT.encode(), None);
    // Its result is kept, and then it is forgotten.
    for _ in 0..2 {
        for label in [0x1_0014, 0x2_0000, 0x2_0014, 0x2_0099, 7] {
            let answer = send(&mut world, child, label, [0, 0, 0, 1]);
            assert_eq!(answer, Error::Gone.encode());
        }
        let _ = world.ask(1, wait(child));
    }
    // Nothing happens after a fault of a Thread that is gone.
    world.fault(child, [14, 0x5000, 0, START]);
    assert!(world.answers.resumed.is_empty() && world.last.is_empty());
}

#[test]
fn capabilities_that_nobody_wants_are_deleted() {
    let mut world = World::new();
    let child = world.spawn(1, &[]);
    world.handle(Badge::Request(number(child)), EXIT.encode(), None);
    // `handle` checks that the slot is empty afterwards.
    let messages = [
        (1, message(0, [0; 4])),
        (1, message(0x1_0014, [0; 4])),
        (1, message(0x2_0000, [0; 4])),
        (1, message(0x2_0010, [0; 4])),
        // `listen` with a word that is not 0, and `listen` of an ended program.
        (1, message(0x2_001b, [1, 0, 0, 0])),
        (child, message(0x2_001b, [0; 4])),
    ];
    for (program, message) in messages {
        let mut plain = world.last.clone();
        for arrived in [None, Some(Arrived::Useless), Some(Arrived::Notification(5))] {
            world.handle(Badge::Request(number(program)), message, arrived);
            // The answer is the same as without the capability.
            if arrived.is_some() {
                assert_eq!(world.last, plain);
            }
            plain.clone_from(&world.last);
            assert!(world.machine.signals.is_empty());
        }
    }
}

#[test]
fn page_faults_go_to_the_memory_server() {
    let mut world = World::new();
    let child = world.spawn(1, &[]);
    // The bits of the code: 0 for a Page that is there, 1 for a write, 2 for a program,
    // 4 for an instruction.
    let codes = [
        (0b0_0100, Access::Read),
        (0b0_0101, Access::Read),
        (0b0_0110, Access::ReadWrite),
        (0b0_0111, Access::ReadWrite),
        (0b1_0100, Access::ReadExecute),
        (0b1_0101, Access::ReadExecute),
    ];
    for (code, access) in codes {
        world.fault(child, [14, 0x5008, code, START]);
        assert_eq!(world.memory.faults.pop(), Some((1, 0x5008, access)));
        assert_eq!(world.answers.resumed, [child]);
    }
    // Other faults have no address, and nobody can repair them.
    world.fault(child, [13, 0x5008, 0, START]);
    assert!(world.memory.faults.is_empty() && world.answers.resumed.is_empty());
    world.ok(1, wait(child));
    let crash = Crash::new(13, 0, START).unwrap();
    assert_eq!(
        world.result(1, &wait(child)),
        (child, Ending::Crashed(crash))
    );
}

#[test]
fn requests_of_protocol_1_go_to_the_memory_server() {
    let mut world = World::new();
    let child = world.spawn(1, &[]);
    let answer = send(&mut world, child, 0x1_0014, [0; 4]);
    assert_eq!(answer, Message::success([80, 100, 0, 0]));
    let answer = send(&mut world, child, 0x1_0014, [0, 1, 0, 0]);
    let expected = Error::InvalidArgument(Argument::Unused);
    assert_eq!(answer, expected.encode());
    let answer = send(&mut world, child, 0x1_0010, [0, 1, 3, 0]);
    assert_eq!(answer, Error::LimitReached.encode());
}

/// Asks whether `program` may share memory with `other`.
fn may_share(world: &mut World, program: u64, other: u64) -> bool {
    let words = [0x1_0000, 1 << 32 | 1, other, 0];
    let answer = send(world, program, 0x1_0012, words);
    assert!([0, 3].contains(&answer.label));
    answer.label == 0
}

#[test]
fn memory_is_shared_only_with_clients_servers_and_children() {
    let mut world = World::new();
    let server = world.server("echo");
    let client = world.client("echo");
    let stranger = world.spawn(1, &[(Permission::Connect, "echo")]);
    let new = world.child(1);
    let programs = [1, server, client, stranger, new, 99, 0, u64::MAX];
    let allowed = |world: &mut World, program| {
        let mut others = vec![];
        for other in programs {
            if may_share(world, program, other) {
                others.push(other);
            }
        }
        others
    };
    assert_eq!(allowed(&mut world, 1), [server, client, stranger]);
    assert_eq!(allowed(&mut world, server), [client]);
    assert_eq!(allowed(&mut world, client), [server]);
    // Its creator is neither a client nor a server.
    assert_eq!(allowed(&mut world, stranger), []);

    world.ok(1, Request::Stop { program: server });
    assert_eq!(allowed(&mut world, client), []);
    assert_eq!(allowed(&mut world, 1), [client, stranger]);
}

#[test]
fn print_is_a_permission() {
    let mut world = World::new();
    let text = |text| Request::Print {
        text: protocol::programs::Text::new(text).unwrap(),
    };
    let quiet = world.spawn(1, &[(Permission::Connect, "programs")]);
    let loud = world.spawn(1, &[(Permission::Connect, "print")]);
    world.ok(1, text("one\n"));
    assert_eq!(world.machine.printed, "one\n");
    world.ok(loud, text("32 characters are not too many.\n"));
    assert_eq!(world.machine.printed, "32 characters are not too many.\n");
    assert_eq!(world.refused(quiet, text("no")), Error::NotAllowed);
    assert_eq!(world.machine.printed, "");
    // What is wrong with the text counts first.
    let wrong = Error::InvalidArgument(Argument::Word1).encode();
    for words in [[0; 4], [9, 0, 0, 0], [0x41, 0x41, 0, 0], [0x7f, 0, 0, 0]] {
        assert_eq!(send(&mut world, quiet, 0x2_001e, words), wrong);
        assert_eq!(send(&mut world, 1, 0x2_001e, words), wrong);
    }
}
