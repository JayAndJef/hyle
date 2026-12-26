//! `allow`, and which programs may use the network.

use protocol::network::{LISTEN_SERVICE, SERVICE};
use protocol::programs::{self, Permission};
use protocol::{Error, Name};
use runtime::either::Either;
use shell::Permissions;
use shell::completion::complete;
use shell::language::{Refusal, parse, word_at_end};

use crate::replace::Paths;
use crate::stand_ins::{SHELL, TestShell, World, number, program, with_shell};

const NETWORK: &str = SERVICE;
const LISTEN: &str = LISTEN_SERVICE;

fn add(world: &World<'_, '_>, paths: &[&str]) {
    let mut files = world.files.server();
    for path in paths {
        files.tree.insert((*path).to_owned(), Some(program()));
    }
}

/// Runs a line, and returns for each program its words and what it may do with the network.
fn run(
    world: &World<'_, '_>,
    shell: &mut TestShell<'_, '_>,
    line: &str,
) -> Vec<(String, Vec<Name>)> {
    let before = world.ran.borrow().len();
    assert_eq!(shell.run_line(line), None, "{line}");
    world.check_nothing_is_left();
    let ran = world.ran.borrow();
    let programs = ran[before..].iter();
    let programs = programs.map(|ran| {
        let services = ran.services.iter();
        let names = services
            .inspect(|(_, permission)| assert_eq!(*permission, Permission::Connect))
            .map(|(name, _)| *name)
            .filter(|name| name.as_str().starts_with(NETWORK));
        (ran.words.join(" "), names.collect())
    });
    programs.collect()
}

/// Checks which programs a line starts, and what each of them may do.
#[track_caller]
fn check(
    world: &World<'_, '_>,
    shell: &mut TestShell<'_, '_>,
    line: &str,
    expected: &[(&str, &[&str])],
) {
    let ran = run(world, shell, line);
    let ran: Vec<(&str, Vec<&str>)> = ran
        .iter()
        .map(|(words, names)| (words.as_str(), names.iter().map(Name::as_str).collect()))
        .collect();
    let expected: Vec<_> = expected
        .iter()
        .map(|(words, names)| (*words, names.to_vec()))
        .collect();
    assert_eq!(ran, expected, "{line}: {}", world.printed());
}

#[test]
fn a_program_gets_what_the_line_says() {
    with_shell(|world, shell| {
        add(world, &["home/a"]);
        for (line, expected) in [
            ("./a", &[("./a", &[][..])][..]),
            ("allow network ./a", &[("./a", &[NETWORK])]),
            ("allow listen ./a x y", &[("./a x y", &[LISTEN])]),
            ("allow network,listen ./a", &[("./a", &[NETWORK, LISTEN])]),
            ("allow listen,network ./a", &[("./a", &[NETWORK, LISTEN])]),
            ("'allow' \"net\"work ./a", &[("./a", &[NETWORK])]),
            // Only the one behind it.
            (
                "allow network ./a; ./a && allow listen ./a",
                &[("./a", &[NETWORK]), ("./a", &[]), ("./a", &[LISTEN])],
            ),
            (
                "./a | allow network ./a | allow listen cat | cat",
                &[
                    ("./a", &[]),
                    ("./a", &[NETWORK]),
                    ("cat", &[LISTEN]),
                    ("cat", &[]),
                ],
            ),
            // As words of another command, they mean nothing.
            (
                "print allow network ./a",
                &[("print allow network ./a", &[])],
            ),
            // `echo` is a program then.
            ("allow network echo hi", &[("echo hi", &[NETWORK])]),
            ("allow network ./a allow", &[("./a allow", &[NETWORK])]),
        ] {
            check(world, shell, line, expected);
            assert_eq!(shell.last_result(), 0, "{line}");
        }
    });
}

#[test]
fn redirections_can_stand_anywhere() {
    with_shell(|world, shell| {
        for line in [
            "allow network echo hi > out",
            "> out allow network echo hi",
            "allow > out network echo hi",
            "allow network > out echo hi",
        ] {
            world.files.server().tree.remove("home/out");
            check(world, shell, line, &[("echo hi", &[NETWORK])]);
            assert_eq!(world.file("home/out").as_deref(), Some("hi\n"), "{line}");
        }
        // What the shell says about the command goes to its `stderr`.
        check(world, shell, "allow network nosuch 2> e", &[]);
        assert_eq!(shell.last_result(), 127);
        let message = "nosuch: there is no such command\n";
        assert_eq!(world.file("home/e").as_deref(), Some(message));
    });
}

#[test]
fn four_tools_may_use_the_network_anyway() {
    with_shell(|world, shell| {
        let tools = ["net", "ping", "host", "fetch"];
        for tool in tools {
            add(world, &[&format!("bin/{tool}"), &format!("home/{tool}")]);
            let path = format!("/bin/{tool}");
            check(world, shell, tool, &[(tool, &[NETWORK])]);
            check(world, shell, &path, &[(&path, &[NETWORK])]);
            let line = format!("allow listen {tool}");
            check(world, shell, &line, &[(tool, &[NETWORK, LISTEN])]);
            // Not twice.
            let line = format!("allow network {tool}");
            check(world, shell, &line, &[(tool, &[NETWORK])]);
            // One of the user has only the same name.
            let own = format!("./{tool}");
            check(world, shell, &own, &[(&own, &[])]);
            let line = format!("{tool} | ./{tool} | cat");
            let expected = [(tool, &[NETWORK][..]), (&own, &[]), ("cat", &[])];
            check(world, shell, &line, &expected);
        }
        for other in ["ps", "log", "shutdown", "cat a.txt", "echo a | cat"] {
            for (words, names) in run(world, shell, other) {
                assert!(names.is_empty(), "{words}");
            }
        }
    });
}

#[test]
fn wrong_lines_are_refused_as_a_whole() {
    use Refusal::{
        Assignment, Keyword, NoPermissions, NothingAllowed, OnlyInBash, OnlyPrograms,
        PermissionTwice, WrongPermission,
    };
    let lines = [
        ("allow", NoPermissions),
        ("allow > a", NoPermissions),
        ("allow | cat", NoPermissions),
        ("allow ./a", WrongPermission),
        ("allow ./a network", WrongPermission),
        ("allow '' cat", WrongPermission),
        ("allow network, cat", WrongPermission),
        ("allow ,network cat", WrongPermission),
        ("allow network,,listen cat", WrongPermission),
        ("allow Network cat", WrongPermission),
        ("allow network-listen cat", WrongPermission),
        ("allow 'network ' cat", WrongPermission),
        ("allow -n network cat", WrongPermission),
        ("allow network,files cat", WrongPermission),
        // Nobody knows yet what these will be.
        ("allow n* cat", WrongPermission),
        ("allow $? cat", WrongPermission),
        ("allow network,network cat", PermissionTwice("network")),
        ("allow listen,network,listen cat", PermissionTwice("listen")),
        ("allow network", NothingAllowed),
        ("allow network; cat", NothingAllowed),
        ("allow network > a", NothingAllowed),
        ("cat | allow listen | cat", NothingAllowed),
        ("allow network, listen cat", WrongPermission),
        ("allow network cd /", OnlyPrograms("cd".into())),
        ("allow network 'pwd'", OnlyPrograms("pwd".into())),
        ("allow network help", OnlyPrograms("help".into())),
        ("allow network exit", OnlyPrograms("exit".into())),
        (
            "allow network allow listen cat",
            OnlyPrograms("allow".into()),
        ),
        ("cat | allow network cd", OnlyPrograms("cd".into())),
        // The command is one as usual.
        ("allow network if", Keyword("if".into())),
        ("allow network 'eval' cat", OnlyInBash("eval".into())),
        ("allow network A=1 cat", Assignment),
        ("allow network echo -e", Refusal::Option("echo")),
        ("allow network cat &", Refusal::Background),
    ];
    with_shell(|world, shell| {
        for (line, refusal) in lines {
            let line = format!("print x; {line}");
            assert_eq!(parse(&line), Err(refusal.clone()), "{line}");
            check(world, shell, &line, &[]);
            assert_eq!(shell.last_result(), 2, "{line}");
            assert_eq!(world.files.server().opened, [], "{line}");
        }
    });
}

/// A file whose name is a permission, or `allow`, must not give anybody anything.
#[test]
fn a_star_never_allows_anything() {
    with_shell(|world, shell| {
        assert_eq!(shell.run_line("cd work"), None);
        let work = |names: &[&str]| {
            let mut files = world.files.server();
            files.tree.retain(|path, _| !path.starts_with("home/work/"));
            for name in names {
                files
                    .tree
                    .insert(format!("home/work/{name}"), Some(program()));
            }
        };
        work(&["allow", "network", "x"]);
        for line in ["* a", "al* network cat", "cat | al* network cat"] {
            check(world, shell, &format!("{line}; print x"), &[]);
            assert_eq!(shell.last_result(), 2, "{line}");
            let message = "shell: allow must stand in the line itself\n";
            assert_eq!(world.printed(), message, "{line}");
        }
        // The line itself says what this command gets, whatever its name is.
        check(world, shell, "allow network ./x*", &[("./x", &[NETWORK])]);
        for name in ["cd", "allow", "eval"] {
            work(&[name]);
            check(world, shell, "allow network *; print x", &[]);
            assert_eq!(shell.last_result(), 2, "{name}");
        }
        work(&["echo"]);
        check(world, shell, "allow network *", &[("echo", &[NETWORK])]);
    });
}

/// The shell can give only what it has. The root program says that, and the shell passes it on.
#[test]
fn a_shell_without_the_permission_says_so() {
    with_shell(|world, shell| {
        add(world, &["bin/net", "home/a"]);
        for (line, command, service) in [
            ("allow network ./a", "./a", NETWORK),
            ("allow listen ./a", "./a", LISTEN),
            ("allow network,listen ./a", "./a", LISTEN),
            ("net", "net", NETWORK),
        ] {
            // The first time connects to servers, and the second one shows which request it is.
            run(world, shell, line);
            let start = world.root.server().requests().len();
            run(world, shell, line);
            let own = world.root.server().requests()[start..].to_vec();
            let place = own
                .iter()
                .filter(|(client, _)| *client == number(SHELL))
                .position(|(_, request)| {
                    matches!(request, Either::Second(programs::Request::Allow { name, .. })
                        if name.as_str() == service)
                });
            let mut root = world.root.server();
            root.refuse_program_after(number(SHELL), place.unwrap(), Error::NotAllowed);
            drop(root);
            world.printed();
            check(world, shell, line, &[]);
            assert_eq!(shell.last_result(), 126, "{line}");
            let permission = if service == LISTEN {
                "listen"
            } else {
                "network"
            };
            let message = format!(
                "{command}: cannot be started: it needs the permission {permission}, which the \
                 shell does not have itself\n"
            );
            assert_eq!(world.printed(), message, "{line}");
        }
    });
}

#[test]
fn the_parser_keeps_the_permissions_apart() {
    let pipelines = parse("allow network a b > c | d").unwrap();
    let [a, d] = pipelines[0].commands.as_slice() else {
        panic!("there are two commands");
    };
    let network = Permissions {
        network: true,
        listen: false,
    };
    assert_eq!((a.permissions, d.permissions.are_none()), (network, true));
    let words: Vec<_> = a.words.iter().map(|word| word.text()).collect();
    assert_eq!(words, [Some("a"), Some("b")]);
    assert_eq!(a.redirections.len(), 1);
}

#[test]
fn tab_completes_the_command_after_the_permissions() {
    let is_command = |line| word_at_end(line).map(|word| word.is_command);
    for (line, expected) in [
        ("al", Some(true)),
        ("allow", Some(true)),
        ("allow ne", Some(false)),
        ("allow network ", Some(true)),
        ("allow network fe", Some(true)),
        ("allow > x network fe", Some(true)),
        ("allow network fetch ", Some(false)),
        ("allow network fetch a", Some(false)),
        ("cat | allow listen f", Some(true)),
        ("cat allow network", Some(false)),
        ("allow wrong ca", Some(true)),
        ("allow wrong cat; ca", None),
    ] {
        assert_eq!(is_command(line), expected, "{line}");
    }
    let paths = Paths::new(&["bin/", "bin/fetch", "home/", "home/fexit"]);
    let text = |line| complete(line, &paths).unwrap().text;
    assert_eq!(text("allow network fe").as_deref(), Some("fetch "));
    assert_eq!(text("al").as_deref(), Some("allow "));
}

#[test]
fn help_names_it() {
    with_shell(|world, shell| {
        assert_eq!(shell.run_line("help"), None);
        assert!(world.printed().contains("allow permissions command"));
    });
}
