//! Which program gets which key, and the keyboard server behind it.

use protocol::keyboard::{self, SERVICE, Special};
use protocol::screen::MAX_KEYS;
use protocol::{Name, TypedRequest};
use runtime::links::Links;
use runtime::server::{Call, Outcome, Server};
use runtime::stand_in::Network;
use screen::KeyboardLink;

use super::*;

#[test]
fn the_program_of_the_visible_terminal_gets_the_keys() {
    let root = StandIn::root();
    let tested = start(&root, TINY);
    tested.give(1, 11);
    tested.give(2, 12);
    let notifications = [11, 12].map(|client| tested.listen(client).unwrap());
    let signals = || notifications.map(|notification| tested.server.signals(notification));
    // All in one signal. The key after Alt+2 already goes to terminal 2.
    tested.press([character('a'), alt('2'), character('b'), character('c')]);
    assert_eq!(signals(), [2, 3]);
    assert_eq!(tested.next_keys(11), [character('a')]);
    assert_eq!(tested.next_keys(12), [character('b'), character('c')]);
    // Terminal 3 belongs to nobody.
    tested.press([alt('3'), character('d'), alt('1'), character('e')]);
    assert_eq!(signals(), [3, 3]);
    assert_eq!(tested.next_keys(11), [character('e')]);
    tested.give(3, 13);
    assert_eq!(tested.next_keys(13), []);
}

/// With Shift, the character is another one.
#[test]
fn alt_and_a_number_chooses_a_terminal() {
    let root = StandIn::root();
    let tested = start(&root, TINY);
    for terminal in 1..=4 {
        let client = 10 + terminal;
        let buffer = tested.client(terminal, client);
        let text = cells(&terminal.to_string());
        assert_eq!(
            tested.draw(client, &buffer, [0, 0], &text),
            Ok(Answer::Draw)
        );
    }
    for (plain, shifted) in "2341".chars().zip("@#$!".chars()) {
        tested.press([alt('9'), alt(plain)]);
        assert_eq!(tested.paper.text(0), plain.to_string());
        tested.press([alt(if plain == '1' { '2' } else { '1' })]);
        tested.press([Key {
            shift: true,
            ..alt(shifted)
        }]);
        assert_eq!(tested.paper.text(0), plain.to_string());
    }
    // None of them has gone to a program, apart from Alt+9.
    for client in 11..=14 {
        assert_eq!(tested.next_keys(client), [alt('9')]);
    }
}

#[test]
fn all_other_keys_go_to_the_program() {
    let root = StandIn::root();
    let tested = start(&root, TINY);
    tested.give(1, 11);
    let one = character('1');
    let keys = [
        one,
        Key { ctrl: true, ..one },
        Key { shift: true, ..one },
        character('!'),
        // This is another key than Alt+2.
        Key {
            ctrl: true,
            ..alt('2')
        },
        alt('0'),
        alt('5'),
        alt('%'),
        Key {
            alt: true,
            ..Key::new(KeyCode::Special(Special::F1))
        },
        Key::new(KeyCode::Special(Special::Delete)),
    ];
    tested.press(keys);
    assert_eq!(tested.next_keys(11), keys);
}

#[test]
fn it_keeps_64_keys_for_each_terminal() {
    let root = StandIn::root();
    let tested = start(&root, TINY);
    // They count from `give` on, also if the program does not exist yet.
    tested.give(1, 11);
    tested.give(2, 12);
    let keys: Vec<_> = ('0'..).map(character).take(MAX_KEYS + 2).collect();
    tested.press(keys.clone());
    tested.press([alt('2')]);
    tested.press(keys.clone());
    let notification = tested.listen(12).unwrap();
    for client in [11, 12] {
        assert_eq!(tested.next_keys(client), keys[..MAX_KEYS]);
    }
    assert_eq!(tested.server.signals(notification), 1);
}

#[test]
fn giving_a_terminal_away_loses_its_keys() {
    let root = StandIn::root();
    let tested = start(&root, TINY);
    tested.give(1, 11);
    tested.press([character('a')]);
    tested.give(1, 11);
    assert_eq!(tested.next_keys(11), []);
    tested.press([character('b')]);
    tested.give(1, 12);
    assert_eq!(tested.next_keys(12), []);
}

/// A client gets signals until it ends, also after a time without a terminal.
#[test]
fn a_notification_belongs_to_the_program() {
    let root = StandIn::root();
    let tested = start(&root, TINY);
    tested.give(1, 11);
    let notification = tested.listen(11).unwrap();
    tested.give(1, 12);
    tested.press([character('a')]);
    assert_eq!(tested.server.signals(notification), 1);
    tested.give(1, 11);
    tested.press([character('b')]);
    assert_eq!(tested.server.signals(notification), 2);
}

#[test]
fn a_program_can_replace_its_notification_and_take_it_back() {
    let root = StandIn::root();
    let tested = start(&root, TINY);
    tested.give(1, 11);
    let first = tested.listen(11).unwrap();
    let second = tested.listen(11).unwrap();
    assert_eq!(
        (tested.server.held(first), tested.server.held(second)),
        (0, 1)
    );
    tested.press([character('a')]);
    assert_eq!(
        (tested.server.signals(first), tested.server.signals(second)),
        (1, 2)
    );
    // More often than there are slots.
    for _ in 0..2 * CLIENTS {
        let notification = tested.listen(11).unwrap();
        tested.server.revoke(notification);
        tested.press([character('b')]);
    }
    assert_eq!(tested.next_keys(11).len(), 1 + 2 * CLIENTS);
}

/// The smallest server for the keyboard.
#[derive(Default)]
struct FakeKeyboard {
    /// Its keys.
    keys: VecDeque<Key>,
    /// Whether somebody has called `listen`.
    listens: bool,
}

impl Server for FakeKeyboard {
    type Request = keyboard::Request;

    fn request(
        &mut self,
        request: keyboard::Request,
        call: &mut Call<'_, keyboard::Request>,
    ) -> Result<Outcome<keyboard::Answer>, Error> {
        assert_eq!(call.client(), program(SERVER));
        Ok(Outcome::Answer(match request {
            keyboard::Request::Describe => return Err(Error::LimitReached),
            keyboard::Request::Listen { .. } => {
                call.take_notification(SlotName::own(20))?;
                self.listens = true;
                keyboard::Answer::Listen
            }
            keyboard::Request::NextKey if self.listens => keyboard::Answer::NextKey {
                key: self.keys.pop_front(),
            },
            // The screen server never types.
            keyboard::Request::NextKey | keyboard::Request::Key { .. } => {
                return Err(Error::NotAllowed);
            }
        }))
    }
}

/// The real way to the keyboard, through its name.
#[test]
fn it_asks_the_keyboard_server() {
    let root = StandIn::root();
    let keyboard = StandIn::new(FakeKeyboard::default());
    let network = Network::new(&root);
    let links = Links::new(network.root(SERVER));
    let name = Name::new(SERVICE).unwrap();
    let link = links.get(name).unwrap();
    let notification = keyboard.notification();
    let mut keys = KeyboardLink::new(link, notification);
    // The keyboard server does not run yet.
    assert_eq!(keys.listen(), refused(Error::NotFound));
    assert_eq!(keys.next_key(), None);

    network.add(5, name, &keyboard).unwrap();
    assert_eq!(keys.listen(), Ok(()));
    assert_eq!(keyboard.signals(notification), 1);
    keyboard
        .server()
        .keys
        .extend([character('a'), character('b')]);
    let found = [(); 3].map(|()| keys.next_key());
    assert_eq!(found, [Some(character('a')), Some(character('b')), None]);

    // It ends, and there is a new one, which does not know the screen server.
    network.end(5);
    assert_eq!(keys.next_key(), None);
    let new = StandIn::new(FakeKeyboard::default());
    let notification = new.notification();
    network.add(6, name, &new).unwrap();
    new.server().keys.push_back(character('c'));
    let mut keys = KeyboardLink::new(link, notification);
    assert_eq!(keys.next_key(), Some(character('c')));
    assert_eq!(new.signals(notification), 1);
}

/// Everything but the keys works, and a keyboard that always has a key does not hold it up.
#[test]
fn it_goes_on_without_a_working_keyboard() {
    /// Always has a key.
    struct Stuck;
    impl Keyboard for Stuck {
        fn next_key(&mut self) -> Option<Key> {
            Some(character('a'))
        }
    }

    let root = StandIn::root();
    let network = Network::new(&root);
    let links = Links::new(network.root(SERVER));
    let link = links.get(Name::new(SERVICE).unwrap()).unwrap();
    let layout = Layout::new(TINY, None).unwrap();
    let paper = Paper::new(TINY, &layout);
    let new = |notification| {
        let clients = Clients::new(network.root(SERVER), notification).unwrap();
        (clients, slots(), layout, Font::new(layout.font()).unwrap())
    };
    let notification = root.notification();
    let (clients, slots, layout, font) = new(notification);
    let missing = KeyboardLink::new(link, notification);
    let server = ScreenServer::new(
        clients,
        slots,
        layout,
        font,
        Colours::Dark,
        paper.clone(),
        missing,
    );
    let server = StandIn::new(server.unwrap());
    let give = Request::Give {
        terminal: TerminalNumber::new(1).unwrap(),
        program: program(11),
    };
    assert_eq!(server.client(INIT).ask(give), Ok(Answer::Give));
    server.signal(1);
    let answer = server.client(11).ask(Request::NextKey);
    assert_eq!(answer, Ok(Answer::NextKey { key: None }));

    let (clients, slots, layout, font) = new(notification);
    let server = ScreenServer::new(clients, slots, layout, font, Colours::Dark, paper, Stuck);
    let server = StandIn::new(server.unwrap());
    server.signal(1);
    assert_eq!(server.client(INIT).ask(give), Ok(Answer::Give));
    assert_eq!(keyboard::Request::NextKey.encode().words, [0; 4]);
}
