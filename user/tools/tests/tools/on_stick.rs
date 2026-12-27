//! The tools in `/usb`. There, `a` and `A` are the same file, and a file gets another number
//! together with its path.

use abi::SlotName;
use files::{FileServer, REPLIES};
use protocol::{
    Message, Name, ProgramNumber, TypedAnswer, TypedRequest, files as messages, stick, streams,
};
use runtime::clients::Clients;
use runtime::example::ExampleServer;
use runtime::kernel::Received;
use runtime::root::Root;
use runtime::stand_in::root::RootStandIn;
use runtime::stand_in::{Network, Reachable, StandIn};

use crate::paper_stick::{Paper, StickServer};
use crate::world::{Calls, FixedTime, ServerCalls, World, keep, ran};

/// The file server with a stick, whose jobs are finished as soon as somebody waits for one.
pub struct OnStick {
    server: StandIn<FileServer<FixedTime, Calls>, REPLIES>,
    stick: &'static StandIn<StickServer<ServerCalls>>,
}

impl OnStick {
    /// Makes both. The file server is program 2, and `stick` is program 8.
    pub fn new(
        root: &'static StandIn<RootStandIn>,
        network: &'static Network<'static>,
        paper: Paper,
    ) -> Self {
        // Each stand-in gives its first Notification the same slot.
        let first = StandIn::new(ExampleServer::<1>::new()).notification();
        let server = FileServer::new(network.root(2), root.notification(), FixedTime, 1_000);
        let server = server.unwrap().with_stick(SlotName::own(9), first);
        let calls = Root::with_calls(root.client(8));
        let clients = Clients::new(calls, root.notification()).unwrap();
        let mut sticks = StickServer::new(clients);
        sticks.plug_in(paper);
        let stick = keep(StandIn::new(sticks));
        assert_eq!(stick.notification(), first);
        let name = Name::new(stick::SERVICE).unwrap();
        network.add(8, name, stick).unwrap();
        Self {
            server: StandIn::with_replies(server),
            stick,
        }
    }

    /// Sends a request, and finishes jobs until there is an answer.
    fn ask<R: TypedRequest>(&self, client: ProgramNumber, request: R) -> Received {
        let asked = self.server.client(client.get()).begin(request);
        let result = loop {
            if let Some(result) = asked.result() {
                break result;
            }
            self.stick.signal(2);
            self.server.signal(1);
        };
        let answer = match result {
            Ok(answer) => answer.encode(),
            Err(protocol::Failure::Error(error)) => error.encode(),
            Err(protocol::Failure::Malformed) => panic!("the answer breaks the protocol"),
        };
        Received {
            badge: 0,
            label: answer.label,
            words: answer.words,
            has_capability: false,
            is_signal: false,
        }
    }
}

impl Reachable for OnStick {
    fn call(
        &self,
        client: ProgramNumber,
        request: Message,
        target: Option<SlotName>,
    ) -> Result<Received, abi::Error> {
        // The answer to `buffer` brings a capability, and never waits.
        if target.is_none() {
            if let Ok(request) = messages::Request::decode(&request) {
                return Ok(self.ask(client, request));
            }
            if let Ok(request) = streams::Request::decode(&request) {
                return Ok(self.ask(client, request));
            }
        }
        self.server.call(client, request, target)
    }

    fn tell_of_ends(&self) {
        self.server.tell_of_ends();
    }
}

/// Returns the paths of everything in `/usb`, with one space between two.
fn paths(world: &World) -> String {
    let tree = world.tree("/usb");
    let paths: Vec<_> = tree.into_iter().map(|(path, _)| path).collect();
    paths.join(" ")
}

#[test]
fn mv_does_not_lose_a_file_with_the_same_name() {
    let world = World::with_stick(&["x/", "x/a", "y/", "y/a", "y/A2", "Y2/", "Y2/A", "z/"]);
    world.go_to("/usb");
    let message = "mv: y/a: would replace z/a, which was moved there just now";
    world.fails("mv x/a y/a z", message);
    assert_eq!(world.read("z/a"), b"x/a");
    // It has the other name there, but it is the same file.
    let message = "mv: Y2/A: would replace x/A, which was moved there just now";
    world.fails("mv z/a Y2/A x", message);
    assert_eq!(world.read("x/a"), b"x/a");
    assert_eq!(paths(&world), "Y2/ Y2/A x/ x/a y/ y/A2 y/a z/");
    // One that was there before can be replaced.
    world.quietly("mv y/a y/A2 x");
    assert_eq!(world.read("x/a"), b"y/a");
}

#[test]
fn mv_can_change_the_case_of_a_name() {
    let world = World::with_stick(&["a", "Dir/", "Dir/b"]);
    world.go_to("/usb");
    world.quietly("mv a A");
    world.quietly("mv dir/b DIR/B");
    assert_eq!(paths(&world), "A Dir/ Dir/B");
    for (line, message) in [
        ("mv a a", "a: is the same as a"),
        ("mv A dir/../A", "A: is the same as dir/../A"),
        ("mv dir/b DIR", "dir/b: is the same as DIR/b"),
    ] {
        world.fails(line, &format!("mv: {message}"));
    }
    // `DIR` is a folder, so this wants to put the folder into itself.
    let message = "mv: dir: cannot become DIR/dir: a folder cannot lie in itself";
    world.fails("mv dir DIR", message);
    assert_eq!(paths(&world), "A Dir/ Dir/B");
}

#[test]
fn mv_says_that_a_file_for_another_place_must_be_copied() {
    let world = World::with_stick(&["a", "d/", "d/b"]);
    world.add("c");
    world.add("e/f");
    let copy = "that is another place, so the file must be copied with cp";
    let copy_all = "that is another place, so the folder must be copied with cp -r";
    world.fails("mv c /usb", &format!("mv: c: cannot become /usb/c: {copy}"));
    world.fails(
        "mv /usb/a .",
        &format!("mv: /usb/a: cannot become ./a: {copy}"),
    );
    world.fails(
        "mv e /usb",
        &format!("mv: e: cannot become /usb/e: {copy_all}"),
    );
    assert_eq!(
        (world.paths(), paths(&world)),
        ("c e/ e/f".into(), "a d/ d/b".into())
    );
    // This is the way.
    world.quietly("cp -r c e /usb");
    world.quietly("rm -r c e");
    world.quietly("cp -r /usb/d .");
    assert_eq!(paths(&world), "a c d/ d/b e/ e/f");
    assert_eq!(world.paths(), "d/ d/b");
    assert_eq!(world.read("/usb/e/f"), b"e/f");
    assert_eq!(world.read("d/b"), b"d/b");
}

#[test]
fn cp_does_not_lose_one_of_two_names_that_differ_in_case() {
    let world = World::with_stick(&["x/"]);
    for path in ["d/A", "d/a", "d/b", "d/sub/f", "d/SUB/F", "d/SUB/g"] {
        world.add(path);
    }
    let message = "cp: d/a: would replace /usb/d/a, which is a copy made just now\n\
        cp: d/sub/f: would replace /usb/d/sub/f, which is a copy made just now\n";
    assert_eq!(world.run("cp -r d /usb"), ran(1, "", message));
    assert_eq!(paths(&world), "d/ d/A d/SUB/ d/SUB/F d/SUB/g d/b x/");
    assert_eq!(world.read("/usb/d/a"), b"d/A");
    assert_eq!(world.read("/usb/d/sub/f"), b"d/SUB/F");
    let message = "cp: d/a: would replace /usb/x/a, which is a copy made just now";
    world.fails("cp d/A d/a /usb/x", message);
    // Everything can be copied again, and then it replaces what is there.
    world.quietly("rm d/a d/sub/f");
    world.write("d/A", b"new");
    world.quietly("cp -r d /usb");
    assert_eq!(world.read("/usb/d/a"), b"new");
    world.go_to("/usb");
    world.fails("cp d/a D/A", "cp: d/a: is the same as D/A");
    world.fails(
        "cp -r d D/SUB/x",
        "cp: d: cannot be copied into itself, to D/SUB/x",
    );
    assert_eq!(world.read("/usb/d/a"), b"new");
}

#[test]
fn rm_removes_a_folder_there() {
    let world = World::with_stick(&["d/", "d/a", "d/e/", "d/e/b", "x"]);
    world.quietly("rm -r /usb/D/E");
    assert_eq!(paths(&world), "d/ d/a x");
    world.go_to("/usb/d");
    world.quietly("rm -r ../../usb/none/../D");
    assert_eq!(paths(&world), "x");
    // As for `/home`, the folder itself stays.
    world.go_to("/");
    world.fails("rm -r /usb", "rm: /usb: not allowed");
    assert_eq!(paths(&world), "");
}

#[test]
fn ls_shows_the_stick() {
    let world = World::with_stick(&["B", "a", "d/", "d/c"]);
    assert_eq!(world.run("ls /"), ran(0, "bin\nhome\ntmp\nusb\n", ""));
    assert_eq!(world.run("ls /usb"), ran(0, "B\na\nd\n", ""));
    assert_eq!(world.run("ls /usb/D"), ran(0, "c\n", ""));
    let long = world.run("ls -l /usb");
    assert_eq!((long.result, long.out.lines().count()), (0, 3), "{long:?}");
    let message = "ls: /usb/none: not found\n";
    assert_eq!(world.run("ls /usb/none"), ran(2, "", message));
}

#[test]
fn cat_does_not_read_what_it_writes() {
    let world = World::with_stick(&["a", "b"]);
    world.go_to("/usb");
    assert_eq!(world.run("cat a >> A").result, 1);
    world.quietly("cat b >> A");
    assert_eq!(world.read("a"), b"ab");
}
