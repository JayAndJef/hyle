//! `make`, `offer`, `connect` and `connect_later`, and the example of the page.

use std::format;

use protocol::Argument;

use super::*;

#[test]
fn the_example_of_the_page() {
    let mut world = World::new();
    // 1 and 2.
    let program = number(2);
    assert_eq!(world.ok(1, create(1000, 10)), Answer::Create { program });
    world.ok(1, allow(2, Permission::Connect, "echo"));
    world.ok(1, begin(2));
    // 3.
    world.kept(2, connect_later("echo"));
    // 4.
    let program = number(3);
    assert_eq!(world.ok(1, create(1000, 20)), Answer::Create { program });
    world.ok(1, allow(3, Permission::Offer, "echo"));
    world.ok(1, begin(3));
    // 5 and 6.
    world.ok(3, offer("echo"));
    assert_eq!(world.given(3), Some(Given::Endpoint { of: 3 }));
    let answer = world.answer_to(2, &connect_later("echo"));
    let Some(Ok(Answer::ConnectLater { server, .. })) = answer else {
        panic!("{answer:?}");
    };
    assert_eq!(server, program);
    let connection = Given::Connection {
        server: 3,
        badge: 2,
    };
    assert_eq!(world.given(2), Some(connection));
    // 8 and 9.
    world.ok(3, NOTIFICATION);
    let kind = ObjectKind::Notification.number();
    let object = Given::Object {
        of: 3,
        index: 0,
        kind,
    };
    assert_eq!(world.given(3), Some(object));
    let notification = world.listen_with(3, 3);
    assert_eq!(world.signals(), [notification]);
    world.ok(3, Request::Watch { program: 2 });
    // 10 and 11.
    assert_eq!(world.ask(2, EXIT), Some(Err(Error::Gone)));
    assert_eq!(world.signals(), [notification]);
    assert_eq!(world.news(3), [2]);
    // 12.
    world.ok(1, wait(0));
    assert_eq!(world.result(1, &wait(0)), (2, Ending::Exited { code: 0 }));
}

#[test]
fn objects_live_until_their_program_ends() {
    let mut world = World::new();
    let child = world.spawn(1, &[]);
    let kinds = [ObjectKind::Reply, ObjectKind::Notification];
    for (index, kind) in kinds.into_iter().enumerate() {
        world.ok(child, Request::Make { kind });
        let given = Given::Object {
            of: child,
            index,
            kind: kind.number(),
        };
        assert_eq!(world.given(child), Some(given));
    }
    assert_eq!(world.seen().objects[&child].len(), 2);
    world.ok(1, stop(child));
    assert!(world.seen().objects.is_empty());
}

#[test]
fn make_knows_two_kinds() {
    let mut world = World::new();
    for kind in [0, 1, 4, u64::MAX] {
        let mut message = NOTIFICATION.encode();
        message.words[0] = kind;
        world.handle(Badge::Request(number(1)), message, None);
        let answer = world.answer_to(1, &NOTIFICATION);
        let expected = Error::InvalidArgument(Argument::Word1);
        assert_eq!(answer, Some(Err(expected)));
    }
}

#[test]
fn a_program_offers_only_what_it_may() {
    let mut world = World::new();
    let child = world.spawn(
        1,
        &[(Permission::Offer, "yes"), (Permission::Connect, "no")],
    );
    let own = |text| format!("{child}{text}");
    for text in ["yes", &own("/"), &own("/shell"), &own("//")] {
        world.ok(child, offer(text));
        assert_eq!(world.given(child), Some(Given::Endpoint { of: child }));
    }
    let foreign = [
        "no",
        "other",
        "1/shell",
        "/shell",
        "programs",
        "print",
        &own(""),
        &own("0/shell"),
        &own("shell"),
        &format!("0{child}/shell"),
        &format!("+{child}/shell"),
        // This is the number plus 2^64.
        "18446744073709551618/x",
    ];
    for text in foreign {
        let error = world.refused(child, offer(text));
        assert_eq!(error, Error::NotAllowed, "{text}");
    }
    // `init` may offer everything, also what an earlier version kept for itself.
    for text in ["programs", "print", "anything"] {
        world.ok(1, offer(text));
    }
}

#[test]
fn no_name_has_a_special_meaning() {
    // These two had one in an earlier version.
    for text in ["programs", "print"] {
        let mut world = World::new();
        let client = world.spawn(1, &[(Permission::Connect, text)]);
        let stranger = world.spawn(1, &[]);
        assert_eq!(world.refused(client, connect(text)), Error::NotFound);
        assert_eq!(world.refused(client, offer(text)), Error::NotAllowed);
        world.kept(client, connect_later(text));
        let server = world.server(text);
        let connection = |badge| Some(Given::Connection { server, badge });
        assert_eq!(world.given(client), connection(client));
        world.ok(1, connect(text));
        assert_eq!(world.given(1), connection(1));
        assert_eq!(world.refused(stranger, connect(text)), Error::NotAllowed);
    }
    let mut world = World::new();
    world.ok(1, offer("programs"));
}

#[test]
fn a_service_belongs_to_one_server_until_that_ends() {
    let mut world = World::new();
    let first = world.server("echo");
    let second = world.spawn(1, &[(Permission::Offer, "echo")]);
    let stranger = world.spawn(1, &[]);
    assert_eq!(world.refused(first, offer("echo")), Error::AlreadyExists);
    assert_eq!(world.refused(second, offer("echo")), Error::AlreadyExists);
    // Whoever may not offer it does not find out that it exists.
    assert_eq!(world.refused(stranger, offer("echo")), Error::NotAllowed);
    world.ok(1, stop(first));
    world.ok(second, offer("echo"));
}

#[test]
fn names_have_to_be_valid() {
    let mut world = World::new();
    for request in [offer("a"), connect("a"), connect_later("a")] {
        for words in [[0; 4], [0x6120, 0, 0, 0], [0x61, 0x61, 0, 0]] {
            let mut message = request.encode();
            message.words = words;
            world.handle(Badge::Request(number(1)), message, None);
            let answer = world.answer_to(1, &request);
            let expected = Error::InvalidArgument(Argument::Word1);
            assert_eq!(answer, Some(Err(expected)));
        }
    }
}

#[test]
fn connect_returns_the_server_and_a_badge() {
    let mut world = World::new();
    let server = world.server("echo");
    let client = world.spawn(1, &[(Permission::Connect, "echo")]);
    let answer = world.ok(client, connect("echo"));
    let expected = number(server);
    assert!(matches!(answer, Answer::Connect { server, .. } if server == expected));
    let connection = |badge| Some(Given::Connection { server, badge });
    assert_eq!(world.given(client), connection(client));
    // The number of the client is the badge, also for `init`.
    world.ok(1, connect("echo"));
    assert_eq!(world.given(1), connection(1));
}

#[test]
fn connecting_again_replaces_the_older_capability() {
    let mut world = World::new();
    let server = world.spawn(1, &[(Permission::Offer, "a"), (Permission::Offer, "b")]);
    world.ok(server, offer("a"));
    world.ok(server, offer("b"));
    let names = [(Permission::Connect, "a"), (Permission::Connect, "b")];
    let client = world.spawn(1, &names);
    // Also through another service of the same server.
    for text in ["a", "a", "b"] {
        world.ok(client, connect(text));
        assert_eq!(world.seen().connections.len(), 1);
    }
}

#[test]
fn connect_has_its_errors_in_order() {
    let mut world = World::new();
    world.server("secret");
    let names = [
        (Permission::Connect, "missing"),
        (Permission::ConnectAndOffer, "mine"),
        (Permission::Offer, "offered"),
    ];
    let client = world.spawn(1, &names);
    world.ok(client, offer("mine"));
    for request in [connect, connect_later] {
        let mut refused = |program, text| world.refused(program, request(text));
        // The answer is the same whether or not there is such a service.
        for text in ["secret", "nothing", "offered", "mine"] {
            assert_eq!(refused(client, text), Error::NotAllowed, "{text}");
        }
    }
    assert_eq!(world.refused(client, connect("missing")), Error::NotFound);
    assert_eq!(world.refused(1, connect("missing")), Error::NotFound);
}

#[test]
fn connect_later_waits_only_if_there_is_no_service() {
    let mut world = World::new();
    let server = world.server("echo");
    let client = world.spawn(1, &[(Permission::Connect, "echo")]);
    let expected = number(server);
    let answer = world.ok(client, connect_later("echo"));
    assert!(matches!(answer, Answer::ConnectLater { server, .. } if server == expected));
}

#[test]
fn everybody_who_waits_for_a_service_gets_it() {
    let mut world = World::new();
    let both = [
        (Permission::Connect, "echo"),
        (Permission::Connect, "other"),
    ];
    let first = world.spawn(1, &both);
    let second = world.spawn(1, &both);
    let third = world.spawn(1, &both);
    world.kept(first, connect_later("echo"));
    world.kept(second, connect_later("echo"));
    world.kept(third, connect_later("other"));
    // `init` offers it, and the numbers of the clients are higher.
    let server = world.spawn(1, &[(Permission::Offer, "echo")]);
    world.ok(server, offer("echo"));
    for client in [first, second] {
        let connection = Given::Connection {
            server,
            badge: client,
        };
        assert_eq!(world.given(client), Some(connection));
    }
    assert_eq!(world.last.len(), 3);
    assert!(world.open.contains(&third));
}

#[test]
fn a_waiting_client_gets_the_next_server_after_one_has_ended() {
    let mut world = World::new();
    let client = world.spawn(1, &[(Permission::Connect, "echo")]);
    let first = world.server("echo");
    world.ok(client, connect("echo"));
    world.ok(1, stop(first));
    assert_eq!(world.refused(client, connect("echo")), Error::NotFound);
    world.kept(client, connect_later("echo"));
    let second = world.server("echo");
    let connection = Given::Connection {
        server: second,
        badge: client,
    };
    assert_eq!(world.given(client), Some(connection));
}
