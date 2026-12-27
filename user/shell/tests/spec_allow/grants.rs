//! Lines that run, and what their programs may do then.

use protocol::Error;
use protocol::network::{LISTEN_SERVICE, SERVICE};
use protocol::programs::Request;

use crate::lines::{Bench, with_bench};
use crate::stand_ins::{SHELL, number};

#[test]
fn the_table_of_the_page() {
    with_bench(|bench| {
        bench.check("./a", 0, &["./a:"]);
        bench.check("allow network ./a", 0, &["./a:network"]);
        bench.check("allow listen ./a", 0, &["./a:listen"]);
        bench.check("allow network,listen ./a", 0, &["./a:network,listen"]);
        bench.check("allow listen,network ./a", 0, &["./a:network,listen"]);
    });
}

#[test]
fn only_the_four_tools_have_the_network_without_the_word() {
    with_bench(|bench| {
        for path in ["bin/networks", "bin/Net", "bin/pin", "bin/fetch2"] {
            bench.add(path);
        }
        for tool in ["net", "ping", "host", "fetch"] {
            for path in [
                tool.to_owned(),
                format!("/bin/{tool}"),
                format!("../bin/./{tool}"),
                format!("work/../../bin/{tool}"),
            ] {
                bench.check(&path, 0, &[&format!("{path}:network")]);
            }
        }
        for other in [
            "cat",
            "echo",
            "ps",
            "log2",
            "networks",
            "Net",
            "pin",
            "fetch2",
            "./net",
            "./fetch",
            "work/ping",
            "/home/work/host",
        ] {
            let done = bench.run(&format!("/bin/echo | {other}"));
            for program in &done.programs {
                assert!(program.ends_with(':'), "{other}: {program}");
            }
        }
    });
}

#[test]
fn a_copy_of_a_tool_gets_only_what_the_line_says() {
    with_bench(|bench| {
        bench.check("./net", 0, &["./net:"]);
        bench.check("allow listen ./net", 0, &["./net:listen"]);
        bench.check("cd work", 0, &[]);
        bench.check("./ping; ping", 0, &["./ping:", "ping:network"]);
    });
}

#[test]
fn a_tool_gets_the_other_permission_in_addition() {
    with_bench(|bench| {
        bench.check("allow listen net", 0, &["net:network,listen"]);
        bench.check("allow network net", 0, &["net:network"]);
        bench.check(
            "allow network,listen /bin/fetch x",
            0,
            &["/bin/fetch|x:network,listen"],
        );
        bench.check("net", 0, &["net:network"]);
    });
}

#[test]
fn it_counts_for_one_command_only() {
    with_bench(|bench| {
        let both = &["./a:network", "./b:"][..];
        for line in [
            "allow network ./a; ./b",
            "allow network ./a;./b",
            "allow network ./a && ./b",
            "allow network ./a | ./b",
            "allow network ./a|./b",
        ] {
            bench.check(line, 0, both);
        }
        bench.check("./a", 0, &["./a:"]);
        bench.check(
            "allow network code 1 || ./b",
            0,
            &["code|1:network", "./b:"],
        );
        bench.check("./a; allow listen ./b", 0, &["./a:", "./b:listen"]);
        bench.check("./a | allow listen ./b", 0, &["./a:", "./b:listen"]);
        bench.check(
            "allow network ./a | ./b | allow listen ./a | cat",
            0,
            &["./a:network", "./b:", "./a:listen", "cat:"],
        );
        bench.check("allow network nosuch; ./a", 0, &["./a:"]);
        bench.check("allow network nosuch | ./a", 0, &["./a:"]);
        bench.check("allow network ./a > none/x; ./a", 0, &["./a:"]);
    });
}

#[test]
fn a_command_that_is_skipped_gives_nothing_to_the_next_one() {
    with_bench(|bench| {
        bench.check("code 1 && allow network ./a", 1, &["code|1:"]);
        bench.check("code 1 && allow network ./a; ./b", 0, &["code|1:", "./b:"]);
        bench.check("./b || allow network ./a; ./b", 0, &["./b:", "./b:"]);
    });
}

#[test]
fn the_word_means_nothing_behind_the_command() {
    with_bench(|bench| {
        bench.check("./a allow network ./b", 0, &["./a|allow|network|./b:"]);
        bench.check("./a 'allow network' ./b", 0, &["./a|allow network|./b:"]);
        bench.check(
            "allow network ./a allow listen ./b",
            0,
            &["./a|allow|listen|./b:network"],
        );
        bench.check("./a # allow network ./b", 0, &["./a:"]);
        bench.check(
            "./a \\; allow network ./b",
            0,
            &["./a|;|allow|network|./b:"],
        );
        bench.world.printed();
        bench.check("echo allow network ./a", 0, &[]);
        assert_eq!(bench.world.printed(), "allow network ./a\n");
    });
}

#[test]
fn another_program_with_this_name_is_no_word_of_the_shell() {
    with_bench(|bench| {
        bench.add("home/allow");
        bench.add("bin/allow");
        bench.check("./allow network ./a", 0, &["./allow|network|./a:"]);
        bench.check("/bin/allow network ./a", 0, &["/bin/allow|network|./a:"]);
        // The built-in one comes before the program in `/bin`.
        bench.check("allow network ./a", 0, &["./a:network"]);
    });
}

#[test]
fn the_rest_of_the_line_is_a_command_as_usual() {
    with_bench(|bench| {
        bench.check(
            "allow network ./a 'b  c' \"d\" \\* $? ~",
            0,
            &["./a|b  c|d|*|0|/home:network"],
        );
        bench.check("allow\tnetwork   './a'", 0, &["./a:network"]);
        bench.check(
            "  allow network ~/a *.txt",
            0,
            &["/home/a|a.txt|b c.txt:network"],
        );
        bench.check("allow network cat", 0, &["cat:network"]);
        bench.check("allow network code 7", 7, &["code|7:network"]);
        bench.check("allow network nosuch", 127, &[]);
        bench.check("allow network ./work", 126, &[]);
        bench.check("allow network ./a.txt", 126, &[]);
    });
}

#[test]
fn it_goes_together_with_redirections_everywhere() {
    with_bench(|bench| {
        for line in [
            "allow network print x > out",
            "> out allow network print x",
            "allow > out network print x",
            "allow network > out print x",
            "allow network print > out x",
        ] {
            bench.world.files.server().tree.remove("home/out");
            bench.check(line, 0, &["print|x:network"]);
            assert_eq!(bench.world.file("home/out").unwrap(), "x\n", "{line}");
        }
        bench.world.printed();
        bench.check("allow network nosuch 2> errors", 127, &[]);
        assert_eq!(bench.world.printed(), "");
        assert_ne!(bench.world.file("home/errors").unwrap(), "");
        bench.check("allow network ./a < nosuch", 1, &[]);
    });
}

#[test]
fn echo_is_the_one_in_the_folder_bin() {
    with_bench(|bench| {
        bench.world.printed();
        bench.check("allow network echo a  b", 0, &["echo|a|b:network"]);
        bench.check(
            "allow listen echo -n c | cat",
            0,
            &["echo|-n|c:listen", "cat:"],
        );
        assert_eq!(bench.world.printed(), "a b\nc");
    });
}

#[test]
fn it_gives_no_trust_and_nothing_else() {
    with_bench(|bench| {
        bench.check(
            "allow network,listen ./a; allow network cat",
            0,
            &["./a:network,listen", "cat:network"],
        );
        let ran = bench.world.ran.borrow();
        assert_eq!((ran[0].is_untrusted, ran[1].is_untrusted), (true, false));
        drop(ran);
        let inspects = |request: &Request| matches!(request, Request::AllowInspect { .. });
        assert!(!bench.requests().iter().any(inspects));
    });
}

/// Runs a line in a new world, in which the root program refuses to allow this service.
fn without(service: &str, line: &str, test: impl Fn(&mut Bench<'_, '_, '_>, crate::lines::Done)) {
    // Finds out which request it is. The first time, everything works.
    let mut place = None;
    let mut before = 0;
    with_bench(|bench| {
        before = bench.requests_of_all_kinds().len();
        bench.run(line);
        place = bench.requests_of_all_kinds()[before..]
            .iter()
            .position(|name| *name == Some(service));
    });
    let place = place.unwrap();
    with_bench(|bench| {
        assert_eq!(bench.requests_of_all_kinds().len(), before);
        let mut root = bench.world.root.server();
        root.refuse_program_after(number(SHELL), place, Error::NotAllowed);
        drop(root);
        bench.world.printed();
        let done = bench.run(line);
        test(bench, done);
    });
}

impl Bench<'_, '_, '_> {
    /// Returns the name of a service of the network for each request to allow it, and `None` for
    /// all other requests of the shell to the root program.
    fn requests_of_all_kinds(&self) -> Vec<Option<&'static str>> {
        let root = self.world.root.server();
        let requests = root.requests().iter();
        let own = requests.filter(|(client, _)| client.get() == SHELL);
        own.map(|(_, request)| match request {
            runtime::either::Either::Second(Request::Allow { name, .. }) => {
                let services = [SERVICE, LISTEN_SERVICE];
                services.into_iter().find(|one| *one == name.as_str())
            }
            _ => None,
        })
        .collect()
    }
}

#[test]
fn a_shell_without_the_permission_says_so() {
    use crate::lines::done;
    for (service, line) in [
        (SERVICE, "allow network ./a"),
        (LISTEN_SERVICE, "allow listen ./a"),
        (SERVICE, "allow network,listen ./a"),
        (LISTEN_SERVICE, "allow network,listen ./a"),
        (LISTEN_SERVICE, "allow listen net"),
    ] {
        without(service, line, |bench, found| {
            assert_eq!(found, done(126, &[]), "{line} without {service}");
            assert_ne!(bench.world.printed(), "", "{line} without {service}");
        });
    }
    without(SERVICE, "allow network ./a; ./b", |_, found| {
        assert_eq!(found, done(0, &["./b:"]));
    });
    without(SERVICE, "allow network ./a && ./b", |_, found| {
        assert_eq!(found, done(126, &[]));
    });
    without(SERVICE, "./b | allow network ./a", |_, found| {
        assert_eq!(found, done(126, &["./b:"]));
    });
    without(SERVICE, "allow network ./a 2> errors", |bench, found| {
        assert_eq!(found, done(126, &[]));
        assert_eq!(bench.world.printed(), "");
        assert_ne!(bench.world.file("home/errors").unwrap(), "");
    });
}
