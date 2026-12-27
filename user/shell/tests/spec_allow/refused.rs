//! Lines that the page refuses, and words that only look like permissions.

use crate::lines::with_bench;

/// What cannot stand behind `allow`, and in front of a command.
const NO_PERMISSIONS: [&str; 24] = [
    "",
    "net",
    "networks",
    "Network",
    "NETWORK",
    "network-listen",
    "network,network",
    "listen,listen",
    "network,listen,network",
    "network,",
    ",network",
    ",",
    "network,,listen",
    "network, listen",
    "listen,power",
    "log",
    "files",
    "''",
    // Blanks in quotes belong to the word.
    "'network '",
    "' listen'",
    "'network, listen'",
    "-n network",
    "-- network",
    "network,listen,",
];

#[test]
fn wrong_permissions() {
    with_bench(|bench| {
        for permissions in NO_PERMISSIONS {
            bench.check_refused(&format!("allow {permissions} ./a"));
            // Nothing in front of it runs, and no file is emptied.
            bench.check_refused(&format!("./b > a.txt; allow {permissions} ./a"));
            bench.check_refused(&format!("./b | allow {permissions} ./a"));
        }
        assert_eq!(bench.world.file("home/a.txt").unwrap(), "one\n");
    });
}

#[test]
fn no_command() {
    with_bench(|bench| {
        for line in [
            "allow",
            "allow network",
            "allow network,listen",
            "allow network;",
            "allow network; ./a",
            "allow network && ./a",
            "allow network || ./a",
            "allow network | ./a",
            "./a | allow network",
            "allow; ./a",
            "allow | ./a",
            "allow network # ./a",
            "allow # network ./a",
            "allow network > out",
            "allow network < a.txt",
        ] {
            bench.check_refused(line);
            bench.check_refused(&format!("./b; {line}"));
        }
    });
}

#[test]
fn built_in_commands() {
    with_bench(|bench| {
        for command in [
            "cd",
            "cd work",
            "pwd",
            "exit",
            "exit 3",
            "help",
            "allow",
            "allow listen ./a",
            "'cd' work",
            "\\pwd",
            "\"exit\"",
            "'allow' listen ./a",
        ] {
            for permissions in ["network", "listen", "network,listen"] {
                bench.check_refused(&format!("allow {permissions} {command}"));
                bench.check_refused(&format!("./b; allow {permissions} {command}"));
                bench.check_refused(&format!("allow {permissions} {command} | cat"));
            }
        }
    });
}

#[test]
fn what_bash_keeps_for_itself_stays_refused() {
    with_bench(|bench| {
        for command in [
            "if",
            "{",
            "time ./a",
            "eval ./a",
            "'eval' ./a",
            "exec ./a",
            "command ./a",
            "source a",
            ". a",
            "A=1 ./a",
            "A+=1 ./a",
            "^a",
            "%1",
            "'%1'",
            "./a &",
            "(./a)",
            "$(./a)",
            "`./a`",
            "\"$X\"",
            "./a 2>&1",
            "./a?",
            "~root",
            "./a 'open",
            "./a \\",
        ] {
            bench.check_refused(&format!("allow network {command}"));
        }
    });
}

#[test]
fn a_command_in_quotes_is_one_word() {
    with_bench(|bench| {
        // Bash would look for a program with this name.
        bench.check("'allow network ./a'", 127, &[]);
        bench.check("'allow network' ./a", 127, &[]);
        bench.check("allow network './a ./b'", 127, &[]);
        bench.check_refused("allow 'network ./a'");
        bench.check_refused("allow 'network ./a' ./b");
    });
}

#[test]
fn a_result_is_no_permission() {
    with_bench(|bench| {
        bench.check_refused("allow $? ./a");
        bench.check_refused("allow \"$?\" ./a");
        bench.check_refused("allow network$? ./a");
        // As a command, it is a word like all others.
        bench.check("./a", 0, &["./a:"]);
        bench.check("allow network $?", 127, &[]);
    });
}

#[test]
fn permissions_never_come_from_the_name_of_a_file() {
    with_bench(|bench| {
        // Somebody has put these files into the folder, such as by unpacking an archive.
        for file in ["network", "listen", "network,listen"] {
            bench.add(&format!("home/{file}"));
        }
        for permissions in [
            "*",
            "net*",
            "netwo*k",
            "listen*",
            "network,*",
            "network*",
            "l*",
        ] {
            bench.check_refused(&format!("allow {permissions} ./a"));
            bench.check_refused(&format!("./b; allow {permissions} ./a"));
        }
    });
}

#[test]
fn the_word_never_comes_from_the_name_of_a_file() {
    with_bench(|bench| {
        // `*` alone becomes `allow network` in this folder, and whatever follows in the line.
        bench
            .world
            .files
            .server()
            .tree
            .insert("home/x".into(), None);
        for file in ["allow", "network"] {
            bench.add(&format!("home/x/{file}"));
        }
        bench.check("cd x", 0, &[]);
        for line in [
            "* ../a",
            "a* network ../a",
            "allo* network ../a",
            "*w net* ../a",
            "a*",
        ] {
            // The shell sees it only when the command runs, as with the words of bash.
            bench.check(&format!("../b; {line}; ../b"), 2, &["../b:"]);
            bench.check(&format!("../b | {line}"), 2, &[]);
        }
    });
}

#[test]
fn a_built_in_command_from_the_name_of_a_file_does_not_run() {
    with_bench(|bench| {
        bench
            .world
            .files
            .server()
            .tree
            .insert("home/x".into(), None);
        for file in ["cd", "eval", "%1"] {
            bench.add(&format!("home/x/{file}"));
        }
        bench.check("cd x", 0, &[]);
        for line in ["c*", "e*", "%*", "*"] {
            if line.starts_with('%') {
                // This one shows in the line already.
                bench.check_refused(&format!("allow network {line}"));
            } else {
                bench.check(&format!("allow network {line}; ../b"), 2, &[]);
            }
        }
        // It has stayed in the folder.
        bench.world.printed();
        bench.check("pwd", 0, &[]);
        assert_eq!(bench.world.printed(), "/home/x\n");
    });
}

#[test]
fn a_program_from_the_name_of_a_file_is_a_command_as_usual() {
    with_bench(|bench| {
        bench.add("home/work/pong");
        bench.check("allow listen work/p*", 0, &["work/ping|work/pong:listen"]);
    });
}

#[test]
fn quotes_around_the_word_give_no_more_than_the_line_says() {
    with_bench(|bench| {
        // The page leaves open whether quotes are allowed here.
        for (line, allowed) in [
            ("'allow' network ./a", "./a:network"),
            ("\\allow network ./a", "./a:network"),
            ("allow 'network' ./a", "./a:network"),
            ("allow \"listen\" ./a", "./a:listen"),
            ("allow net\\work ./a", "./a:network"),
            ("allow network','listen ./a", "./a:network,listen"),
        ] {
            let found = bench.run(line);
            if found.result == 2 {
                assert_eq!(found.programs, [""; 0], "{line}");
            } else {
                assert_eq!(
                    (found.result, &found.programs[..]),
                    (0, &[allowed.to_owned()][..]),
                    "{line}"
                );
            }
        }
    });
}

#[test]
fn a_refused_line_changes_nothing_for_the_next_one() {
    with_bench(|bench| {
        bench.check_refused("allow network,listen cd");
        bench.check("./a", 0, &["./a:"]);
        bench.check_refused("allow network ./a; allow listen");
        bench.check("./a | ./b", 0, &["./a:", "./b:"]);
    });
}
