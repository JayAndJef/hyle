//! The clients of the runtime, `Terminal` and `Stream`, against the real server. They find it by
//! its name, as programs in locOS do.

use std::fmt::Write as _;

use protocol::keyboard::Key;
use protocol::streams::{Direction, Kind};
use protocol::terminal::{INPUT, OUTPUT, Size, Stop, TerminalNumber, Way};
use protocol::{Error, Name};
use runtime::links::Links;
use runtime::stand_in::{Network, Node, StandIn};
use runtime::streams::{Stream, Writer};
use runtime::terminal::Terminal;

use crate::common::{INIT, SERVER, SHELL, World, ctrl, key, keys, number, refused};

/// The name of the service.
fn service() -> Name {
    Name::new(TerminalNumber::One.service()).unwrap()
}

/// Runs a test with the links of `init`, of the shell and of a tool that the shell has started.
fn with_links(test: impl FnOnce(&World<'_>, &Network<'_>, [Links<Node<'_, '_>>; 3])) {
    let root = StandIn::root();
    let world = World::without_shell(&root, 20, 4);
    root.server().set_creator(number(31), number(SHELL));
    let network = Network::new(&root);
    network.add(SERVER, service(), &world.server).unwrap();
    let links = [INIT, SHELL, 31].map(|program| Links::new(network.root(program)));
    test(&world, &network, links);
}

#[test]
fn a_shell_and_a_tool_use_the_terminal() {
    with_links(|world, network, links| {
        let [init, shell, tool] = links.each_ref().map(|links| links.get(service()).unwrap());
        assert_eq!(Terminal::new(init).control(number(SHELL)), Ok(()));
        let terminal = Terminal::new(shell);
        let size = Size {
            columns: 20,
            rows: 4,
        };
        assert_eq!(terminal.size(), Ok(size));
        let (stdin, stdout) = (Stream::new(shell, INPUT), Stream::new(shell, OUTPUT));
        assert_eq!(stdin.kind(), Ok((Kind::Terminal, Direction::Read)));
        assert_eq!(stdout.kind(), Ok((Kind::Terminal, Direction::Write)));
        assert_eq!(stdout.write(b"$ "), Ok(()));

        // The shell reads its line by keys.
        let notification = world.server.notification();
        assert_eq!(terminal.listen(notification), Ok(()));
        assert_eq!(terminal.set_way(Way::Keys), Ok(()));
        let before = world.server.signals(notification);
        world.press(keys("ls"));
        assert!(world.server.signals(notification) > before);
        assert_eq!(terminal.next_key(), Ok(Some(key('l'))));
        assert_eq!(terminal.next_key(), Ok(Some(key('s'))));
        assert_eq!(terminal.next_key(), Ok(None));
        assert_eq!(terminal.set_way(Way::Lines), Ok(()));

        // It lets the tool in, which reads and prints.
        assert_eq!(stdin.let_in(number(31)), Ok(()));
        assert_eq!(stdout.let_in(number(31)), Ok(()));
        world.enter("hallo\n");
        let input = Stream::new(tool, INPUT);
        let mut bytes = [0; 4];
        assert_eq!(input.read(&mut bytes), Ok(4));
        assert_eq!(&bytes, b"hall");
        assert_eq!(input.read(&mut bytes), Ok(2));
        assert_eq!(&bytes[..2], b"o\n");
        world.press([ctrl('d')]);
        assert_eq!(input.read(&mut bytes), Ok(0));
        let mut writer = Writer::to_stream(Stream::new(tool, OUTPUT));
        writeln!(writer, "the answer is {}", 42).unwrap();
        assert_eq!(writer.finish(), Ok(()));
        assert!(world.grid.shows("the answer is 42"));

        world.press([ctrl('c')]);
        assert_eq!(terminal.next_stop(), Ok(Some(Stop::CtrlC)));
        assert_eq!(terminal.next_stop(), Ok(None));
        network.end(31);
        assert_eq!(shell.take_back(number(31)), Ok(()));
        assert_eq!(stdout.write(b"$ "), Ok(()));
    });
}

#[test]
fn a_tool_hears_the_errors_of_the_page() {
    with_links(|_, _, links| {
        let [init, shell, tool] = links.each_ref().map(|links| links.get(service()).unwrap());
        Terminal::new(init).control(number(SHELL)).unwrap();
        let terminal = Terminal::new(tool);
        let not_allowed = Error::NotAllowed;
        assert_eq!(terminal.control(number(31)), refused(not_allowed));
        assert_eq!(terminal.set_way(Way::Keys), refused(not_allowed));
        assert_eq!(terminal.next_key(), refused(not_allowed));
        assert_eq!(terminal.next_stop(), refused(not_allowed));
        assert_eq!(terminal.size(), refused(not_allowed));
        let output = Stream::new(tool, OUTPUT);
        assert_eq!(output.write(b"x"), refused(Error::NotFound));
        assert_eq!(output.kind(), refused(Error::NotFound));

        Stream::new(shell, OUTPUT).let_in(number(31)).unwrap();
        assert_eq!(output.write(b"x"), Ok(()));
        // It may print, but it does not read.
        assert_eq!(terminal.set_way(Way::Keys), refused(not_allowed));
        assert_eq!(output.close(), Ok(()));
        assert_eq!(output.write(b"x"), refused(Error::NotFound));

        Stream::new(shell, INPUT).let_in(number(31)).unwrap();
        Terminal::new(shell).set_way(Way::Keys).unwrap();
        assert_eq!(terminal.set_way(Way::Keys), refused(Error::AlreadyExists));
    });
}

/// More than a buffer, so it takes several requests, and cuts characters in two.
#[test]
fn a_long_text_arrives_whole() {
    with_links(|world, _, links| {
        let [init, shell, _] = links.each_ref().map(|links| links.get(service()).unwrap());
        Terminal::new(init).control(number(SHELL)).unwrap();
        let text = "é漢\n".repeat(30_000) + "x";
        assert_eq!(Stream::new(shell, OUTPUT).write(text.as_bytes()), Ok(()));
        assert_eq!(world.grid.rows(), ["é漢", "é漢", "é漢", "x"]);
        assert!(
            world
                .grid
                .cells()
                .iter()
                .all(|cell| cell.character != '\u{fffd}')
        );
    });
}

/// The key that a program gets has the same number as the one from the screen.
#[test]
fn a_key_arrives_with_all_that_was_held_down() {
    with_links(|world, _, links| {
        let [init, shell, _] = links.each_ref().map(|links| links.get(service()).unwrap());
        Terminal::new(init).control(number(SHELL)).unwrap();
        let terminal = Terminal::new(shell);
        terminal.set_way(Way::Keys).unwrap();
        for number in [0x2_0000_0063, 0x7_0011_001c, 0x5_0000_0041, 0x10_ffff] {
            let key = Key::from_number(number).unwrap();
            world.press([key]);
            assert_eq!(terminal.next_key(), Ok(Some(key)));
        }
    });
}
