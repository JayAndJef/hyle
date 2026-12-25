//! The functions of `runtime::streams`, against the server. The other modules test the rules.
//! Here it only matters that both sides understand each other.

use std::fmt::Write as _;

use protocol::pipes::{Answer, NO_READER, Request, SERVICE};
use protocol::streams::{Direction, Kind};
use protocol::{Failure, Name};
use runtime::links::Links;
use runtime::stand_in::{Network, StandIn};
use runtime::streams::{Stream, Writer};

use crate::common::{SERVER, SHELL, World, number, pattern};

#[test]
fn a_pipe_joins_two_programs() {
    let root = StandIn::root();
    let world = World::new(&root);
    let network = Network::new(&root);
    let service = Name::new(SERVICE).unwrap();
    network.add(SERVER, service, &world.server).unwrap();

    let links = Links::new(network.root(SHELL));
    let link = links.get(service).unwrap();
    let Ok(Answer::Make { reading, writing }) = link.ask(&Request::Make) else {
        panic!("a pipe can be made");
    };
    let (input, output) = (Stream::new(link, reading), Stream::new(link, writing));
    assert_eq!(input.kind(), Ok((Kind::Pipe, Direction::Read)));
    assert_eq!(output.kind(), Ok((Kind::Pipe, Direction::Write)));

    // A tool that the shell has created writes.
    root.server().set_creator(number(31), number(SHELL));
    output.let_in(number(31)).unwrap();
    output.close().unwrap();
    let tool_links = Links::new(network.root(31));
    let tool = Stream::new(tool_links.get(service).unwrap(), writing);
    let mut writer = Writer::to_stream(tool);
    writeln!(writer, "hello").unwrap();
    assert!(!writer.has_no_reader());
    writer.finish().unwrap();
    // As much as there is room for.
    let bytes = pattern(1, 65_530);
    tool.write(&bytes).unwrap();

    let mut read = vec![0; 100_000];
    assert_eq!(input.read(&mut read), Ok(65_536));
    assert_eq!(read[..6], *b"hello\n");
    assert!(read[6..65_536] == bytes);

    tool.write(b"end").unwrap();
    network.end(31);
    assert_eq!(input.read(&mut read), Ok(3));
    assert_eq!(input.read(&mut read), Ok(0));
    input.close().unwrap();
}

/// So that `print!` can end the program.
#[test]
fn a_writer_notices_that_nobody_reads() {
    let root = StandIn::root();
    let world = World::new(&root);
    let network = Network::new(&root);
    let service = Name::new(SERVICE).unwrap();
    network.add(SERVER, service, &world.server).unwrap();
    let links = Links::new(network.root(31));
    let link = links.get(service).unwrap();
    let Ok(Answer::Make { reading, writing }) = link.ask(&Request::Make) else {
        panic!("a pipe can be made");
    };
    Stream::new(link, reading).close().unwrap();
    let mut writer = Writer::to_stream(Stream::new(link, writing));
    writeln!(writer, "hello").unwrap();
    assert!(writer.has_no_reader());
    assert_eq!(writer.finish(), Err(Failure::Error(NO_READER)));
}
