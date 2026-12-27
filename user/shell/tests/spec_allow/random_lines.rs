//! Random lines, whose permissions a small model works out from the page.
//!
//! The variable `PROPTEST_CASES` changes how many there are.

use proptest::prelude::*;
use proptest::sample::select;

use crate::lines::{Bench, Done, with_bench};

/// What stands behind `allow`, and which permissions it names. `None` means that the line is
/// refused.
const PERMISSIONS: [(&str, Option<[bool; 2]>); 11] = [
    ("network", Some([true, false])),
    ("network", Some([true, false])),
    ("listen", Some([false, true])),
    ("listen", Some([false, true])),
    ("network,listen", Some([true, true])),
    ("listen,network", Some([true, true])),
    ("network,network", None),
    ("network,", None),
    ("Network", None),
    ("net*", None),
    ("$?", None),
];

/// What a command does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    /// It is a program that ends with this result.
    Program(u8),
    /// It is one of the four tools that may use the network anyway.
    Tool,
    /// It is `cat`, which looks for the files that its arguments name.
    Cat,
    /// There is no such program.
    Missing,
    /// It is built in, and is no program.
    BuiltIn,
    /// It is `echo`, which is both.
    Echo,
    /// The line is refused.
    Refused,
}

const COMMANDS: [(&str, Kind); 19] = [
    ("./a", Kind::Program(0)),
    ("./a", Kind::Program(0)),
    ("/home/b", Kind::Program(0)),
    ("./net", Kind::Program(0)),
    ("work/ping", Kind::Program(0)),
    ("code 3", Kind::Program(3)),
    ("code 0", Kind::Program(0)),
    ("cat", Kind::Cat),
    ("net", Kind::Tool),
    ("/bin/ping", Kind::Tool),
    ("../bin/fetch", Kind::Tool),
    ("'host'", Kind::Tool),
    ("nosuch", Kind::Missing),
    ("network", Kind::Missing),
    ("cd", Kind::BuiltIn),
    ("pwd", Kind::BuiltIn),
    ("echo", Kind::Echo),
    ("if", Kind::Refused),
    ("eval", Kind::Refused),
];

const ARGUMENTS: [(&str, &str); 9] = [
    ("allow", "allow"),
    ("network", "network"),
    ("listen", "listen"),
    ("network,listen", "network,listen"),
    ("'allow network ./a'", "allow network ./a"),
    ("\\;", ";"),
    ("\"|\"", "|"),
    ("x", "x"),
    ("none*", "none*"),
];

#[derive(Clone, Debug)]
struct Command {
    allow: Option<(&'static str, Option<[bool; 2]>)>,
    words: &'static str,
    kind: Kind,
    arguments: Vec<(&'static str, &'static str)>,
    /// Between which words a redirection stands.
    redirection: Option<usize>,
}

impl Command {
    fn text(&self) -> String {
        let mut words = Vec::new();
        if let Some((permissions, _)) = self.allow {
            words.extend(["allow", permissions]);
        }
        words.extend(self.words.split(' '));
        words.extend(self.arguments.iter().map(|(written, _)| *written));
        if let Some(place) = self.redirection {
            words.insert(place % (words.len() + 1), "> work/out");
        }
        words.join(" ")
    }

    fn is_refused(&self, is_alone: bool) -> bool {
        let is_wrong = matches!(self.allow, Some((_, None)));
        let must_be_program = self.allow.is_some() || !is_alone;
        is_wrong || self.kind == Kind::Refused || must_be_program && self.kind == Kind::BuiltIn
    }

    /// Returns what runs, if it is a program, and the result.
    fn run(&self, is_alone: bool) -> (Option<String>, u8) {
        let result = match self.kind {
            Kind::Missing => return (None, 127),
            Kind::BuiltIn => return (None, 0),
            Kind::Echo if is_alone && self.allow.is_none() => return (None, 0),
            Kind::Program(result) => result,
            Kind::Cat if !self.arguments.is_empty() => 1,
            Kind::Cat | Kind::Tool | Kind::Echo => 0,
            Kind::Refused => panic!("the line was refused"),
        };
        let mut words: Vec<_> = self
            .words
            .split(' ')
            .map(|word| word.trim_matches('\''))
            .collect();
        words.extend(self.arguments.iter().map(|(_, meant)| *meant));
        let [mut network, listen] = self.allow.and_then(|(_, both)| both).unwrap_or_default();
        network |= self.kind == Kind::Tool;
        let mut allowed = Vec::new();
        if network {
            allowed.push("network");
        }
        if listen {
            allowed.push("listen");
        }
        (
            Some(format!("{}:{}", words.join("|"), allowed.join(","))),
            result,
        )
    }
}

fn command() -> impl Strategy<Value = Command> {
    (
        prop::option::of(select(&PERMISSIONS[..])),
        select(&COMMANDS[..]),
        prop::collection::vec(select(&ARGUMENTS[..]), 0..3),
        prop::option::weighted(0.2, any::<usize>()),
    )
        .prop_map(|(allow, (words, kind), mut arguments, redirection)| {
            if kind == Kind::BuiltIn {
                // They would complain.
                arguments.clear();
            }
            Command {
                allow,
                words,
                kind,
                arguments,
                redirection,
            }
        })
}

#[derive(Clone, Debug)]
struct Line {
    /// What stands before each pipeline, and its commands. The first one has nothing before it.
    pipelines: Vec<(&'static str, Vec<Command>)>,
    comment: bool,
}

impl Line {
    fn text(&self) -> String {
        let mut text = String::new();
        for (index, (before, commands)) in self.pipelines.iter().enumerate() {
            if index > 0 {
                text += before;
            }
            let commands: Vec<_> = commands.iter().map(Command::text).collect();
            text += &commands.join("|");
        }
        if self.comment {
            text += " # ; allow network,listen ./a";
        }
        text
    }

    /// Says what the page wants.
    fn expected(&self, last: u8) -> Done {
        let mut all = self.pipelines.iter();
        let is_refused = all.any(|(_, commands)| {
            let mut commands_left = commands.iter();
            commands_left.any(|command| command.is_refused(commands.len() == 1))
        });
        let mut done = Done {
            programs: Vec::new(),
            result: if is_refused { 2 } else { last },
        };
        for (index, (before, commands)) in self.pipelines.iter().enumerate() {
            let runs = match *before {
                _ if is_refused => false,
                _ if index == 0 => true,
                "&&" => done.result == 0,
                "||" => done.result != 0,
                _ => true,
            };
            if !runs {
                continue;
            }
            for command in commands {
                let (program, result) = command.run(commands.len() == 1);
                done.programs.extend(program);
                done.result = result;
            }
        }
        done
    }
}

fn line() -> impl Strategy<Value = Line> {
    let connector = select(&[";", "&&", "||"][..]);
    let pipeline = prop::collection::vec(command(), 1..4);
    let pipelines = prop::collection::vec((connector, pipeline), 1..4);
    (pipelines, any::<bool>()).prop_map(|(pipelines, comment)| Line { pipelines, comment })
}

/// Pieces of lines, in no order.
const PIECES: [&str; 32] = [
    "allow", "allow", "allow ", "network", "network ", "listen ", "listen", ",", " ", " ", " ",
    ";", "&&", "||", "|", "./a", "./a ", "./b ", "a*", "*", "'", "\"", "\\", "$?", "#", "> out",
    "< ", "echo ", "cat ", "cd ", "~", "=",
];

/// Counts how often a word is in the line, at most.
fn count(line: &str, word: &str) -> usize {
    line.matches(word).count()
}

fn runs_and_says(bench: &mut Bench<'_, '_, '_>, line: &str) -> Done {
    let done = bench.run(line);
    if done.result == 2 {
        assert_ne!(bench.world.printed(), "", "{line}");
    }
    done
}

/// Says how many cases each random test has.
fn cases() -> u32 {
    let wanted = std::env::var("PROPTEST_CASES").ok();
    wanted.map_or(300, |count| count.parse().unwrap())
}

proptest! {
    #![proptest_config(ProptestConfig {
        cases: cases(),
        failure_persistence: None,
        ..ProptestConfig::default()
    })]

    #[test]
    fn programs_get_what_the_line_says(lines in prop::collection::vec(line(), 1..60)) {
        // One line after the other in the same shell, so nothing may be left of the one before.
        with_bench(|bench| {
            for line in lines {
                let text = line.text();
                let expected = line.expected(bench.shell.last_result());
                assert_eq!(runs_and_says(bench, &text), expected, "{text}");
            }
        });
    }

    #[test]
    fn nobody_gets_what_is_not_in_the_line(
        lines in prop::collection::vec(prop::collection::vec(select(&PIECES[..]), 0..14), 1..60),
    ) {
        with_bench(|bench| {
            // Files with bad names, for `*`.
            for file in ["allow", "listen", "network"] {
                bench.add(&format!("home/{file}"));
            }
            for pieces in lines {
                let line = pieces.concat();
                // Without `\` and quotes, as the shell could read it.
                let plain = line.replace(['\\', '\'', '"'], "");
                let done = bench.run(&line);
                for permission in ["network", "listen"] {
                    let allowed = done.programs.iter().filter(|program| {
                        let (_, allowed) = program.rsplit_once(':').unwrap();
                        allowed.split(',').any(|one| one == permission)
                    });
                    let allowed = allowed.count();
                    let most = count(&plain, "allow").min(count(&plain, permission));
                    assert!(allowed <= most, "{line}: {done:?}");
                }
            }
        });
    }
}
