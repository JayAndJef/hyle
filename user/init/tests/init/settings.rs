//! What `init` does with the two files with settings.

use super::*;

/// Starts everything with this file of the user.
fn with_user_file(file: &[u8]) -> (World, InitOnPaper) {
    started_with(|notes| notes.settings = Some(file.to_vec()))
}

/// Starts everything with this `system.conf`.
fn with_system_file(text: &str) -> (World, InitOnPaper) {
    let world = World::new(Some(screen()));
    let mut init = world.init(archive_with("", Some(text)));
    init.step();
    world.check(&init);
    (world, init)
}

fn log(world: &World) -> String {
    world.notes.borrow().log.clone()
}

/// The words behind the name of a program that begin like this.
fn setting(world: &World, name: &str, start: &str) -> Option<String> {
    let words = world.words(name).0;
    words.into_iter().find(|word| word.starts_with(start))
}

#[test]
fn everybody_gets_the_settings_of_the_user() {
    let file = b"keyboard = de\nfont = 12x24\ncolours = light\ntime-zone = -03:30\n\
                 prompt = \"> \"\n";
    let (world, mut init) = with_user_file(file);
    let check = |world: &World| {
        assert_eq!(world.words("keyboard").0, ["keyboard", "layout=de"]);
        let words = world.words("screen").0;
        assert_eq!(words[2..], ["font=24", "colours=light"]);
        for number in 1..=4 {
            let words = world.words(&format!("shell/{number}")).0;
            assert_eq!(words, ["shell", "prompt=> "]);
        }
        assert_eq!(world.notes.borrow().zone, Some(-210));
    };
    check(&world);
    assert_eq!(log(&world), "");

    // They reach every new program too. A change of the file counts only from the next start of
    // the computer.
    world.notes.borrow_mut().settings = Some(b"keyboard = fr\nprompt = \n".to_vec());
    for name in ["files", "clock", "keyboard"] {
        world.time.set(world.time.get() + 60_000);
        world.end(name, PANICKED);
        init.step();
        world.check(&init);
        check(&world);
    }
}

/// The example at the end of the page.
#[test]
fn a_mistake_is_in_the_log_and_all_else_counts() {
    let (world, _init) = with_user_file(b"keyboard = de\nfont = huge\nprompt = \"> \"\n");
    assert_eq!(
        log(&world),
        "init: /home/settings.conf, line 2: wrong value\n"
    );
    assert_eq!(
        setting(&world, "keyboard", "layout"),
        Some("layout=de".into())
    );
    assert_eq!(setting(&world, "screen", "font"), None);
    assert_eq!(
        setting(&world, "shell/1", "prompt"),
        Some("prompt=> ".into())
    );
}

#[test]
fn many_mistakes_do_not_fill_the_log() {
    for (count, expected) in [(20, 20), (21, 21), (65_000, 21)] {
        let (world, _init) = with_user_file("x\n".repeat(count).as_bytes());
        let log = log(&world);
        // Files larger than 65,536 bytes have one mistake in all.
        if count * 2 > 65_536 {
            let line = "init: /home/settings.conf: the file has more than 65,536 bytes\n";
            assert_eq!(log, line);
            continue;
        }
        assert_eq!(log.lines().count(), expected);
        let last = "init: /home/settings.conf has 1 more mistakes";
        assert_eq!(log.lines().last() == Some(last), count > 20);
    }
}

#[test]
fn a_file_that_is_no_text_does_not_count() {
    let (world, _init) = with_user_file(b"keyboard = de\n\xff\n");
    assert_eq!(
        log(&world),
        "init: /home/settings.conf: the file is not UTF-8\n"
    );
    assert_eq!(
        setting(&world, "keyboard", "layout"),
        Some("layout=us".into())
    );
}

#[test]
fn if_files_never_runs_the_built_in_settings_count() {
    let world = World::new(Some(screen()));
    {
        let mut notes = world.notes.borrow_mut();
        notes.broken.insert("files".to_owned(), u32::MAX);
        notes.settings = Some(b"keyboard = de".to_vec());
    }
    let mut init = world.init(archive(""));
    init.step();
    world.check(&init);
    // All but `files` and the four shells.
    assert_eq!(world.running().len(), 12);
    assert_eq!(
        setting(&world, "keyboard", "layout"),
        Some("layout=us".into())
    );
}

#[test]
fn the_shells_begin_at_home_if_they_can() {
    for (home, folder) in [
        (Home::Folder, "/home"),
        (Home::Nothing, "/home"),
        (Home::Full, "/"),
        (Home::File, "/"),
    ] {
        let (world, _init) = started_with(|notes| notes.home = home);
        let shell = world.running()["shell/2"];
        let links = Links::new(world.network.root(shell.get()));
        let files = Files::new(links.get(Name::new("files").unwrap()).unwrap());
        assert_eq!(files.folder().unwrap(), folder);
        assert_eq!(world.running().len(), 17);
        // `init` has made the folder.
        assert!(world.notes.borrow().home != Home::Nothing);
    }
}

#[test]
fn the_system_file_changes_what_a_program_may_use() {
    let text = "clock.ports = 0x70-0x73\nclock.interrupts = 9 10\ndisk.interrupts = 130\n\
                files.priority = 51\npipes.memory = 300\n";
    let (world, _init) = with_system_file(text);
    // `files` must stay above the shells, and 51 is free for both.
    assert_eq!(log(&world), "");
    let running = world.running();
    let root = world.root.server();
    assert_eq!(root.ports(running["clock"]), PortRange::new(0x70, 4));
    let interrupts = root.interrupts(running["clock"]);
    let interrupts: Vec<_> = interrupts.iter().map(|one| one.get()).collect();
    assert_eq!(interrupts, [9, 10]);
    drop(root);
    assert_eq!(
        world.words("disk").0,
        ["disk", "interrupt=130", "limited=yes"]
    );
    let requests = world.requests();
    let created = requests.iter().filter_map(|request| match request {
        programs::Request::Create {
            limit, priority, ..
        } => Some((priority.get(), limit.get())),
        _ => None,
    });
    let created: Vec<_> = created.collect();
    assert_eq!(created[4].0, 51);
    assert_eq!(created[5], (51, 300));
}

#[test]
fn a_mistake_in_the_system_file_is_in_the_log() {
    let (world, _init) = with_system_file("log.priority = 70\nfiles.memory = 2/6\nshell.x = 1\n");
    let expected = "init: system.conf, line 1: wrong value\n\
                    init: system.conf, line 3: unknown name\n";
    assert_eq!(log(&world), expected);
    assert_eq!(world.running().len(), 17);
}

#[test]
fn the_system_file_divides_the_time() {
    let text = "shell.time = 92\npower.time = 38\nterminal.time = 35\n";
    let (world, _init) = with_system_file(text);
    assert_eq!(log(&world), "");
    let times = times(&world);
    // Without a USB controller, each shell gets a quarter of its 20, and of the 12 of `stick`.
    // Without a network card, it gets a quarter of 32 more.
    assert_eq!(times["shell/3"], 108);
    assert_eq!(times["power"], 38);
    assert_eq!(times["terminal/4"], 35);
    assert_eq!(times["log"], 30);
}

#[test]
fn more_time_than_there_is_does_not_count() {
    let text = "log.time = 1\nshell.time = 140\nlog.memory = 600\n";
    let (world, _init) = with_system_file(text);
    let reason = "all amounts of the time together are more than 920 thousandths";
    let expected =
        format!("init: system.conf, line 1: {reason}\ninit: system.conf, line 2: {reason}\n");
    assert_eq!(log(&world), expected);
    assert_eq!(times(&world), times(&started().0));
}

/// Otherwise nothing would be left for the shells.
#[test]
fn more_memory_than_there_is_does_not_count() {
    let text = "log.memory = 59000\nshell.memory = 1/12\nclock.interrupts = 9";
    let (world, _init) = with_system_file(text);
    let log = log(&world);
    assert!(
        log.starts_with("init: system.conf: there are only "),
        "{log}"
    );
    assert_eq!(log.lines().count(), 1);
    let shells = |world: &World| {
        let requests = world.requests();
        let limits = requests.iter().filter_map(|request| match request {
            programs::Request::Create { limit, .. } => Some(limit.get()),
            _ => None,
        });
        limits.collect::<Vec<_>>()
    };
    assert_eq!(shells(&world), shells(&started().0));
    let running = world.running();
    let interrupts = world.root.server().interrupts(running["clock"]).len();
    assert_eq!(interrupts, 1);
}
