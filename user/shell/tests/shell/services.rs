//! Which programs get the services `power` and `log`, as `docs/spec/shell.md` says.

use std::collections::BTreeSet;

use protocol::programs::{self, Permission};
use runtime::either::Either;

use crate::stand_ins::{Ran, TERMINAL_NAME, World, name, program, with_shell};

/// Puts programs with these paths into the tree. The path is written from the top.
fn add(world: &World<'_, '_>, paths: &[&str]) {
    let mut files = world.files.server();
    for path in paths {
        files.tree.insert((*path).to_owned(), Some(program()));
    }
}

/// Checks that a program has the usual services and these, and may only connect.
#[track_caller]
fn check_services(ran: &Ran, extra: &[&str]) {
    let usual = ["files", "clock", "pipes", TERMINAL_NAME];
    let expected: BTreeSet<_> = usual
        .iter()
        .chain(extra)
        .map(|one| name(one).as_str().to_owned())
        .collect();
    let found = ran.services.iter();
    let found: Vec<_> = found
        .map(|(name, permission)| {
            assert_eq!(*permission, Permission::Connect, "{:?}", ran.words);
            name.as_str().to_owned()
        })
        .collect();
    assert_eq!(found.len(), expected.len(), "{:?}: {found:?}", ran.words);
    let found: BTreeSet<_> = found.into_iter().collect();
    assert_eq!(found, expected, "{:?}", ran.words);
}

/// Returns how many programs were allowed to look at others.
fn inspectors(world: &World<'_, '_>) -> usize {
    let root = world.root.server();
    let requests = root.requests().iter();
    let requests = requests.filter(|(_, request)| {
        matches!(
            request,
            Either::Second(programs::Request::AllowInspect { .. })
        )
    });
    requests.count()
}

#[test]
fn only_three_files_get_power_or_the_log() {
    with_shell(|world, shell| {
        add(
            world,
            &[
                "bin/log",
                "bin/shutdown",
                // Names that are nearly the same.
                "bin/logs",
                "bin/lo",
                "bin/Log",
                "bin/shutdown2",
                "bin/poweroff",
                // Copies with the right name.
                "home/work/log",
                "home/work/shutdown",
                "home/log",
                "home/bin/log",
                "home/bin/shutdown",
            ],
        );
        world.files.server().tree.insert("home/bin".into(), None);
        assert_eq!(shell.run_line("cd work"), None);
        for (line, extra) in [
            ("log", &["log"][..]),
            ("/bin/log", &["log"]),
            ("../../bin/log", &["log"]),
            ("/home/../bin/./log -n 5", &["log"]),
            ("shutdown", &["power"]),
            ("/bin/shutdown", &["power"]),
            ("../../bin/shutdown now", &["power"]),
            ("reboot", &["power"]),
            ("/bin/reboot", &["power"]),
            ("ps", &[]),
            ("free", &[]),
            ("logs", &[]),
            ("lo", &[]),
            ("Log", &[]),
            ("shutdown2", &[]),
            ("poweroff", &[]),
            ("print log", &[]),
            ("cat < x", &[]),
            ("./log", &[]),
            ("../log", &[]),
            ("../bin/log", &[]),
            ("/home/work/log", &[]),
            ("./shutdown", &[]),
            ("../bin/shutdown", &[]),
        ] {
            let before = (world.ran.borrow().len(), inspectors(world));
            assert_eq!(shell.run_line(line), None, "{line}");
            assert_eq!(shell.last_result(), 0, "{line}: {}", world.printed());
            world.check_nothing_is_left();
            let all = world.ran.borrow();
            assert_eq!(all.len(), before.0 + 1, "{line}");
            let ran = &all[before.0];
            check_services(ran, extra);
            let is_in_bin = !["./", "../l", "../bin", "/home/work"]
                .iter()
                .any(|start| line.starts_with(start));
            assert_eq!(ran.is_untrusted, !is_in_bin, "{line}");
            // `log` and `shutdown` cannot look at others.
            let inspects = ["ps", "free"].contains(&line);
            let expected = before.1 + usize::from(inspects);
            assert_eq!(inspectors(world), expected, "{line}");
        }
    });
}

/// In a pipeline, each command gets its own services, and not those of its neighbour.
#[test]
fn a_neighbour_in_a_pipeline_gets_nothing_more() {
    with_shell(|world, shell| {
        add(world, &["bin/log", "bin/shutdown", "home/log"]);
        let line = "log | cat | ./log | shutdown";
        assert_eq!(shell.run_line(line), None);
        world.check_nothing_is_left();
        let all = world.ran.borrow();
        let extra = [&["log"][..], &[], &[], &["power"]];
        assert_eq!(all.len(), extra.len());
        for (ran, extra) in all.iter().zip(extra) {
            check_services(ran, extra);
        }
    });
}
