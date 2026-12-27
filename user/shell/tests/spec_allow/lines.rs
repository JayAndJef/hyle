//! Runs lines, and finds out what each program may do.

use std::collections::BTreeSet;

use protocol::network::{LISTEN_SERVICE, SERVICE};
use protocol::programs::{self, Permission};
use runtime::either::Either;

use crate::stand_ins::{Ran, SHELL, TERMINAL_NAME, TestShell, World, program, with_shell};

/// Programs in every test, next to those that all tests of the shell have. The paths are written
/// from the top.
const PROGRAMS: [&str; 10] = [
    "bin/net",
    "bin/ping",
    "bin/host",
    "bin/fetch",
    "home/a",
    "home/b",
    // Copies with the names of the tools.
    "home/net",
    "home/fetch",
    "home/work/ping",
    "home/work/host",
];

/// What a line has done.
#[derive(Debug, PartialEq, Eq)]
pub struct Done {
    /// Each program that has run: its words with `|` between them, a colon, and what it may do
    /// with the network.
    pub programs: Vec<String>,
    pub result: u8,
}

/// Shortens a comparison.
pub fn done(result: u8, programs: &[&str]) -> Done {
    Done {
        programs: programs.iter().map(|&one| one.into()).collect(),
        result,
    }
}

/// A shell in `/home` with more programs.
pub struct Bench<'b, 'w, 'a> {
    pub world: &'b World<'w, 'a>,
    pub shell: &'b mut dyn RunLine,
}

/// The shell. Its type hides here, because it names how long the world lives.
pub trait RunLine {
    /// Runs a line, and returns whether the shell goes on.
    fn goes_on(&mut self, line: &str) -> bool;
    fn last_result(&self) -> u8;
}

impl RunLine for TestShell<'_, '_> {
    fn goes_on(&mut self, line: &str) -> bool {
        self.run_line(line).is_none()
    }

    fn last_result(&self) -> u8 {
        Self::last_result(self)
    }
}

/// Runs a test with such a shell.
pub fn with_bench(test: impl FnOnce(&mut Bench<'_, '_, '_>)) {
    with_shell(|world, shell| {
        let mut bench = Bench { world, shell };
        for path in PROGRAMS {
            bench.add(path);
        }
        test(&mut bench);
    });
}

impl Bench<'_, '_, '_> {
    /// Adds a program.
    pub fn add(&self, path: &str) {
        let mut files = self.world.files.server();
        files.tree.insert(path.into(), Some(program()));
    }

    /// Runs a line that does not end the shell.
    pub fn run(&mut self, line: &str) -> Done {
        let (before, asked) = (self.world.ran.borrow().len(), self.requests().len());
        assert!(self.shell.goes_on(line), "the shell has ended: {line}");
        self.world.check_nothing_is_left();
        let ran = self.world.ran.borrow();
        let programs: Vec<_> = ran[before..].iter().map(describe).collect();
        // No program that has begun is missing in this list.
        let begun = self.requests()[asked..]
            .iter()
            .filter(|request| matches!(request, programs::Request::Begin { .. }))
            .count();
        assert_eq!(begun, programs.len(), "{line}");
        Done {
            programs,
            result: self.shell.last_result(),
        }
    }

    /// Checks what a line does.
    #[track_caller]
    pub fn check(&mut self, line: &str, result: u8, programs: &[&str]) {
        assert_eq!(self.run(line), done(result, programs), "{line}");
    }

    /// Checks that a line is refused: nothing runs, nobody is asked for a program, no file is
    /// opened, and there is a message.
    #[track_caller]
    pub fn check_refused(&mut self, line: &str) {
        let (asked, opened) = (self.requests().len(), self.opened());
        self.world.printed();
        self.check(line, 2, &[]);
        assert_eq!(self.requests().len(), asked, "{line}");
        assert_eq!(self.opened(), opened, "{line}");
        assert_ne!(self.world.printed(), "", "{line}");
    }

    fn opened(&self) -> usize {
        self.world.files.server().opened.len()
    }

    /// Returns what the shell has asked the root program about others so far.
    pub fn requests(&self) -> Vec<programs::Request> {
        let root = self.world.root.server();
        let requests = root.requests().iter();
        let own = requests.filter(|(client, _)| client.get() == SHELL);
        own.filter_map(|(_, request)| match request {
            Either::Second(request) => Some(*request),
            Either::First(_) => None,
        })
        .collect()
    }
}

/// Says what a program was, and what it may do with the network. Everything else that it may do
/// must be as without `allow`.
fn describe(ran: &Ran) -> String {
    let mut names = BTreeSet::new();
    for (name, permission) in &ran.services {
        assert_eq!(*permission, Permission::Connect, "{:?}", ran.words);
        names.insert(name.as_str());
    }
    let mut allowed = Vec::new();
    for (service, short) in [(SERVICE, "network"), (LISTEN_SERVICE, "listen")] {
        if names.remove(service) {
            allowed.push(short);
        }
    }
    let usual = BTreeSet::from(["files", "clock", "pipes", TERMINAL_NAME]);
    assert_eq!(names, usual, "{:?}", ran.words);
    format!("{}:{}", ran.words.join("|"), allowed.join(","))
}
