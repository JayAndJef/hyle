//! Several programs, and requests that wait: who gets an answer when, and what happens if a
//! program, the stick or `stick` is gone meanwhile.

use protocol::files::{Answer, DISK_FAILED, Request, Rights};
use protocol::stick::Outcome as Values;
use protocol::{Error, Failure, streams};

use crate::paper_stick::Paper;
use crate::world::{Asked, FILE, FOLDER, Program, World, how};

/// How a request has ended.
fn failed<T>(error: Error) -> Option<Result<T, Failure>> {
    Some(Err(Failure::Error(error)))
}

/// Begins a `look_up`.
fn look_up(program: &Program, path: &str) -> Asked<Request> {
    let [path] = program.put([path]);
    program.begin(Request::LookUp { path })
}

/// Begins to remove a file.
fn remove(program: &Program, path: &str) -> Asked<Request> {
    let [path] = program.put([path]);
    program.begin(Request::Remove { path, kind: FILE })
}

/// Begins to open a file.
fn open(program: &Program, path: &str, number: u64) -> Asked<Request> {
    let [path] = program.put([path]);
    let how = how(number);
    program.begin(Request::Open {
        path,
        how,
        follow: true,
    })
}

/// Returns this many programs that see everything, from number 20 on.
fn programs(world: &'static World, count: u64) -> Vec<Program> {
    let new = |number| world.child(number, ("/", "/"), Rights::ReadWrite);
    (20..20 + count).map(new).collect()
}

/// Returns whether a `look_up` has found something.
fn has_found(asked: &Asked<Request>) -> bool {
    matches!(asked.result(), Some(Ok(Answer::LookUp { .. })))
}

#[test]
fn others_are_served_while_a_job_runs() {
    let world = World::with(&["a", "d/"]).stay();
    let init = world.init();
    init.fill("/home/x", b"at home");
    let (on_stick, _) = init.open("/usb/a", 3).unwrap();
    let [one, two] = programs(world, 2).try_into().unwrap_or_else(|_| panic!());
    // Every program sends its first request here, which needs no stick.
    assert_eq!(
        (one.folder(), two.folder()),
        (Ok("/".into()), Ok("/".into()))
    );

    let slow = look_up(&one, "/usb/a");
    assert!(slow.result().is_none() && world.stick().is_busy());
    // `ask` would finish the job if one of these had to wait. So this counts the jobs.
    world.jobs();
    assert_eq!(two.contents("/home/x"), b"at home");
    two.fill("/home/y", b"new");
    two.make_folder("/home/d").unwrap();
    two.rename("/home/y", "/home/d/y").unwrap();
    two.remove("/home/d/y", FILE).unwrap();
    two.remove("/home/d", FOLDER).unwrap();
    two.set_folder("/home").unwrap();
    assert_eq!(two.names("/"), Ok("bin home tmp usb".into()));
    assert_eq!(two.names("/usb/../home"), Ok("x".into()));
    assert_eq!(two.ask(Request::Space).map(drop), Ok(()));
    // Neither do these need the stick.
    init.kind(on_stick).unwrap();
    init.close(on_stick).unwrap();
    // A request that is wrong in any case gets its error at once.
    two.remove("/home/none", FILE).unwrap_err();
    two.look_up("/usb/a:b").unwrap_err();
    assert!(slow.result().is_none() && world.stick().is_busy());
    assert_eq!(world.jobs(), "");
    world.step();
    assert!(has_found(&slow));
}

#[test]
fn requests_for_the_stick_come_one_after_the_other() {
    let world = World::with(&["a", "b"]).stay();
    let programs = programs(world, 3);
    let removes = remove(&programs[0], "/usb/a");
    let finds = look_up(&programs[1], "/usb/a");
    let renames = {
        let [old, new] = programs[2].put(["/usb/b", "/usb/a"]);
        programs[2].begin(Request::Rename { old, new })
    };
    assert_eq!(world.jobs(), "look_up a");
    world.step();
    // The second request would find the file if it came between.
    assert_eq!(world.jobs(), "remove a 1");
    assert!(removes.result().is_none());
    world.step();
    assert_eq!(removes.result(), Some(Ok(Answer::Remove)));
    assert_eq!(finds.result(), None);
    assert_eq!(world.jobs(), "look_up a");
    world.step();
    assert_eq!(finds.result(), failed(Error::NotFound));
    assert_eq!(renames.result(), None);
    world.settle();
    assert_eq!(renames.result(), Some(Ok(Answer::Rename)));
    assert_eq!(world.jobs(), "look_up b, look_up a, rename b a");
    assert_eq!(world.paths(), "a");
}

#[test]
fn a_signal_without_a_reason_changes_nothing() {
    let world = World::with(&["a"]).stay();
    let init = world.init();
    world.tell();
    let asked = look_up(init, "/usb/a");
    for _ in 0..3 {
        world.tell();
    }
    assert!(asked.result().is_none());
    // The job is finished, but nobody has said so.
    world.finish();
    assert!(asked.result().is_none());
    world.tell();
    assert!(has_found(&asked));
    world.tell();
    assert_eq!(world.jobs(), "look_up a");
}

#[test]
fn move_to_waits_for_the_requests_before() {
    let world = World::with(&["a"]).stay();
    let programs = programs(world, 2);
    let (stream, _) = programs[0].open("/usb/a", 2).unwrap();
    let (other, _) = programs[1].open("/usb/a", 1).unwrap();
    let count = programs[0].put_bytes(b"longer");
    let write = programs[0].begin(streams::Request::Write { stream, count });
    let position = protocol::files::Position::new(4).unwrap();
    let moves = programs[1].begin(Request::MoveTo {
        stream: other,
        position,
    });
    assert!(moves.result().is_none());
    world.settle();
    assert_eq!(
        write.result(),
        Some(Ok(streams::Answer::Write { count: 6 }))
    );
    assert_eq!(moves.result(), Some(Ok(Answer::MoveTo { size: 6 })));
    assert_eq!(programs[1].read(other, 9), Ok(b"er".to_vec()));
}

#[test]
fn a_request_sees_what_is_true_at_its_turn() {
    let world = World::with(&["a", "b"]).stay();
    let programs = programs(world, 3);
    let init = world.init();
    let (stream, _) = init.open("/usb/a", 3).unwrap();
    let number = protocol::ProgramNumber::new(programs[1].number).unwrap();
    let share = streams::Request::Admit {
        stream,
        program: number,
    };
    init.ask(share).unwrap();
    // Two reads of one stream: the second one goes on behind the first.
    let first = init.begin(streams::Request::Write { stream, count: 1 });
    let second = programs[1].begin(streams::Request::Read { stream, most: 5 });
    world.settle();
    assert_eq!(
        first.result(),
        Some(Ok(streams::Answer::Write { count: 1 }))
    );
    assert_eq!(
        second.result(),
        Some(Ok(streams::Answer::Read { count: 0 }))
    );

    // The bytes and the path count as they are when the turn comes.
    let busy = look_up(&programs[2], "/usb/b");
    let finds = look_up(&programs[1], "/usb/b");
    programs[1].put(["/usb/x"]);
    world.settle();
    assert!(has_found(&busy));
    assert_eq!(finds.result(), failed(Error::NotFound));

    // A file that is open when a request comes, and closed when its turn comes.
    let (stream, _) = programs[2].open("/usb/b", 1).unwrap();
    let busy = look_up(&programs[0], "/usb/b");
    let removes = remove(&programs[1], "/usb/b");
    programs[2].close(stream).unwrap();
    world.settle();
    assert!(has_found(&busy));
    assert_eq!(removes.result(), Some(Ok(Answer::Remove)));
    // And the other way round.
    let opens = open(&programs[0], "/usb/a", 1);
    let removes = remove(&programs[1], "/usb/a");
    world.settle();
    assert!(matches!(opens.result(), Some(Ok(Answer::Open { .. }))));
    assert_eq!(removes.result(), failed(Error::NotAllowed));
}

#[test]
fn thirty_requests_can_wait() {
    let world = World::with(&["a"]).stay();
    let programs = programs(world, 33);
    for program in &programs {
        program.folder().unwrap();
    }
    let mut asked: Vec<_> = programs[..30]
        .iter()
        .map(|program| look_up(program, "/usb/a"))
        .collect();
    assert!(asked.iter().all(|one| one.result().is_none()));
    assert_eq!(
        look_up(&programs[30], "/usb/a").result(),
        failed(Error::LimitReached)
    );
    // Everything else goes on.
    programs[30].fill("/home/x", b"x");
    assert_eq!(programs[30].names("/"), Ok("bin home tmp usb".into()));

    // One place is free after one answer, and after the end of a program.
    world.step();
    assert!(has_found(&asked[0]));
    asked.push(look_up(&programs[30], "/usb/a"));
    assert_eq!(
        look_up(&programs[31], "/usb/a").result(),
        failed(Error::LimitReached)
    );
    world.end(&programs[5]);
    asked.push(look_up(&programs[31], "/usb/a"));
    assert!(asked[31].result().is_none());
    assert_eq!(
        look_up(&programs[32], "/usb/a").result(),
        failed(Error::LimitReached)
    );
    // The first one leaves a job behind, which takes no place.
    world.end(&programs[1]);
    asked.push(look_up(&programs[32], "/usb/a"));
    assert!(asked[32].result().is_none());
    world.settle();
    for (index, one) in asked.iter().enumerate() {
        assert_eq!(has_found(one), ![1, 5].contains(&index), "{index}");
    }
    // Two of the 33 have left. One had a job by then.
    assert_eq!(world.stick().jobs.len(), 32);
    assert!(has_found(&{
        let one = look_up(&programs[7], "/usb/a");
        world.step();
        one
    }));
}

#[test]
fn a_program_can_end_while_it_waits() {
    let world = World::with(&["a", "b", "c"]).stay();
    let programs = programs(world, 3);
    let busy = look_up(&programs[0], "/usb/a");
    let removes = remove(&programs[1], "/usb/b");
    let last = look_up(&programs[2], "/usb/c");
    world.end(&programs[1]);
    world.settle();
    assert!(has_found(&busy) && has_found(&last));
    assert_eq!(removes.result(), None);
    assert_eq!(world.jobs(), "look_up a, look_up c");
    assert_eq!(world.paths(), "a b c");
}

#[test]
fn a_program_can_end_while_its_job_runs() {
    // After so many jobs. The last one makes the file, and it stays.
    for (jobs, paths) in [(0, "a"), (1, "a new")] {
        let world = World::with(&["a"]).stay();
        let programs = programs(world, 2);
        let opens = open(&programs[0], "/usb/new", 10);
        for _ in 0..jobs {
            world.step();
        }
        let other = look_up(&programs[1], "/usb/a");
        world.end(&programs[0]);
        // The job goes on, and nobody else gets its result.
        assert!(world.stick().is_busy() && other.result().is_none());
        world.settle();
        assert!(opens.result().is_none() && has_found(&other));
        assert_eq!(world.paths(), paths);
        // Nobody has the new file open.
        if jobs == 1 {
            programs[1].remove("/usb/new", FILE).unwrap();
        }
    }
}

#[test]
fn a_second_message_gives_up_the_first() {
    // The program has no Thread for this. A copy of its capability has.
    let world = World::with(&["a", "b"]).stay();
    let programs = programs(world, 2);
    let first = remove(&programs[0], "/usb/a");
    let waits = remove(&programs[1], "/usb/b");
    let second = look_up(&programs[0], "/usb/a");
    assert_eq!(first.result(), failed(Error::Gone));
    let third = look_up(&programs[1], "/usb/b");
    assert_eq!(waits.result(), failed(Error::Gone));
    world.settle();
    assert!(has_found(&second) && has_found(&third));
    assert_eq!(world.jobs(), "look_up a, look_up a, look_up b");
    assert_eq!(world.paths(), "a b");

    // The first request has left only its job behind. A third message gives up the second.
    let first = look_up(&programs[0], "/usb/a");
    let second = remove(&programs[0], "/usb/a");
    let third = look_up(&programs[0], "/usb/b");
    assert_eq!(first.result(), failed(Error::Gone));
    assert_eq!(second.result(), failed(Error::Gone));
    world.settle();
    assert!(has_found(&third));
    assert_eq!(world.jobs(), "look_up a, look_up b");
    assert_eq!(world.paths(), "a b");
}

#[test]
fn a_stick_that_is_gone_takes_its_requests_and_streams_along() {
    // The same stick comes back, another one comes, or none.
    for next in ["the same", "another", "none"] {
        let world = World::with(&["a", "d/"]).stay();
        let programs = programs(world, 4);
        let (stream, _) = programs[0].open("/usb/a", 3).unwrap();
        programs[0].set_folder("/usb").unwrap();
        let begun = look_up(&programs[1], "/usb/a");
        let removes = remove(&programs[2], "/usb/a");
        let reads = programs[3].put(["/usb/a"]);
        let reads = programs[3].begin(Request::LookUp { path: reads[0] });
        let paper = world.stick().pull_out();
        match next {
            "the same" => world.plug_in(paper),
            "another" => world.plug_in(Paper::with(&["a", "b"])),
            _ => {}
        }
        world.settle();
        assert_eq!(begun.result(), failed(DISK_FAILED), "{next}");
        assert_eq!(removes.result(), failed(DISK_FAILED), "{next}");
        assert_eq!(reads.result(), failed(DISK_FAILED), "{next}");
        // Only the job that had begun was given to `stick`.
        assert_eq!(world.stick().jobs.len(), 3, "{next}");

        let init = &programs[0];
        assert_eq!(init.read(stream, 1), Err(DISK_FAILED));
        assert_eq!(init.write(stream, b"x"), Err(DISK_FAILED));
        assert_eq!(init.move_to(stream, 0), Err(DISK_FAILED));
        assert_eq!(world.stick().jobs.len(), 3, "{next}");
        // Other mistakes count first.
        assert_eq!(init.read(stream + 1, 1), Err(Error::NotFound));
        // Paths lead to the new stick, and the old stream does not keep its files open.
        match next {
            "the same" => init.remove("a", FILE).unwrap(),
            "another" => assert_eq!(init.names("."), Ok("a b".into())),
            _ => assert_eq!(init.names("."), Err(Error::NotFound)),
        }
        init.close(stream).unwrap();
        assert_eq!(init.close(stream), Err(Error::NotFound));
    }
}

#[test]
fn a_stick_can_change_between_two_jobs() {
    for jobs in 0..4 {
        let world = World::with(&["a", "d/"]).stay();
        let init = world.init();
        let [old, new] = init.put(["/usb/a", "/usb/d/new"]);
        let renames = init.begin(Request::Rename { old, new });
        for _ in 0..jobs {
            world.step();
        }
        assert!(renames.result().is_none());
        world.finish();
        // The result is there, but the server does not know it yet.
        let paper = world.stick().pull_out();
        let is_last = jobs == 3;
        assert_eq!(paper.paths(), if is_last { "d/ d/new" } else { "a d/" });
        world.plug_in(paper.clone());
        world.tell();
        let expected = if is_last {
            Some(Ok(Answer::Rename))
        } else {
            failed(DISK_FAILED)
        };
        assert_eq!(renames.result(), expected, "{jobs}");
        assert_eq!(world.paths(), paper.paths());
        assert_eq!(
            init.names("/usb").unwrap().len(),
            if is_last { 1 } else { 3 }
        );
    }
}

#[test]
fn stick_can_end_at_every_moment() {
    for jobs in 0..4 {
        for is_finished in [false, true] {
            let world = World::with(&["a", "d/"]).stay();
            let programs = programs(world, 3);
            let (stream, _) = programs[2].open("/usb/a", 1).unwrap();
            let (other, _) = programs[2].open("/home/x", 11).unwrap();
            programs[2].close(stream).unwrap();
            let (stream, _) = programs[2].open("/usb/d/../a", 1).unwrap();
            let [old, new] = programs[0].put(["/usb/d", "/usb/new"]);
            let renames = programs[0].begin(Request::Rename { old, new });
            let waits = look_up(&programs[1], "/usb/a");
            for _ in 0..jobs.min(2) {
                world.step();
            }
            if is_finished {
                world.finish();
            }
            world.end_stick();
            // Nobody has told the server yet. It notices this as soon as it asks.
            let is_told = jobs % 2 == 0;
            if !is_told {
                assert_eq!(programs[2].names("/"), Ok("bin home tmp".into()));
            }
            world.tell();
            assert_eq!(renames.result(), failed(DISK_FAILED), "{jobs}");
            assert_eq!(waits.result(), failed(DISK_FAILED), "{jobs}");
            assert_eq!(programs[1].look_up("/usb/a"), Err(Error::NotFound));
            assert_eq!(programs[2].read(stream, 1), Err(DISK_FAILED));
            assert_eq!(programs[2].write(other, b"x"), Ok(1));

            // The next one counts its sticks from 1 again.
            world.start_stick();
            world.plug_in(Paper::with(&["a"]));
            assert_eq!(world.stick().number(), 1);
            assert_eq!(programs[1].look_up("/usb/a").unwrap().0, FILE);
            assert_eq!(programs[2].read(stream, 1), Err(DISK_FAILED));
            assert_eq!(programs[2].move_to(stream, 1), Err(DISK_FAILED));
            programs[2].close(stream).unwrap();
            programs[1].remove("/usb/a", FILE).unwrap();
        }
    }
}

#[test]
fn a_new_stick_server_does_not_get_the_old_requests() {
    let world = World::with(&["a"]).stay();
    let programs = programs(world, 3);
    let begun = remove(&programs[0], "/usb/a");
    let waits = remove(&programs[1], "/usb/a");
    world.end_stick();
    world.start_stick();
    world.plug_in(Paper::with(&["a"]));
    // The server connects to the new one before it hears of the end of the old one.
    assert_eq!(programs[2].names("/"), Ok("bin home tmp usb".into()));
    world.tell();
    world.settle();
    assert_eq!(begun.result(), failed(DISK_FAILED));
    assert_eq!(waits.result(), failed(DISK_FAILED));
    assert_eq!((world.jobs(), world.paths()), (String::new(), "a".into()));
    // Its requests work.
    let finds = look_up(&programs[2], "/usb/a");
    world.settle();
    assert!(has_found(&finds));
}

#[test]
fn a_request_waits_only_if_there_is_a_stick() {
    let world = World::with(&["a"]).stay();
    let programs = programs(world, 3);
    let begun = look_up(&programs[0], "/usb/a");
    world.stick().pull_out();
    // The job is still in progress, and this one need not wait for its end.
    assert_eq!(
        look_up(&programs[1], "/usb/a").result(),
        failed(Error::NotFound)
    );
    assert!(world.stick().is_busy());
    world.plug_in(Paper::with(&["b"]));
    let finds = look_up(&programs[2], "/usb/b");
    assert!(finds.result().is_none());
    world.settle();
    assert_eq!(begun.result(), failed(DISK_FAILED));
    assert!(has_found(&finds));
}

#[test]
fn the_end_of_another_program_is_not_that_of_stick() {
    let world = World::with(&["a"]).stay();
    let programs = programs(world, 2);
    let (stream, _) = programs[0].open("/usb/a", 1).unwrap();
    let reads = programs[0].begin(streams::Request::Read { stream, most: 1 });
    programs[1].folder().unwrap();
    world.end(&programs[1]);
    assert!(reads.result().is_none() && world.stick().is_busy());
    world.settle();
    assert_eq!(reads.result(), Some(Ok(streams::Answer::Read { count: 1 })));
}

#[test]
fn a_stream_ends_with_its_last_user_also_while_somebody_waits() {
    let world = World::with(&["a"]).stay();
    let programs = programs(world, 3);
    let (stream, _) = programs[0].open("/usb/a", 1).unwrap();
    let busy = look_up(&programs[1], "/usb/a");
    let _reads = programs[0].begin(streams::Request::Read { stream, most: 1 });
    let removes = remove(&programs[2], "/usb/a");
    world.end(&programs[0]);
    world.settle();
    assert!(has_found(&busy));
    assert_eq!(removes.result(), Some(Ok(Answer::Remove)));
    assert_eq!(world.jobs(), "look_up a, look_up a, look_up a, remove a 1");
}

#[test]
fn stick_can_say_what_it_wants() {
    let world = World::with(&["a", "d/"]).stay();
    let init = world.init();
    let (stream, _) = init.open("/usb/a", 3).unwrap();
    let lie = |first, second| {
        world.stick().lie = Some(Values {
            first,
            second,
            third: 0,
        });
    };
    // More bytes than asked for, and more than fit into the buffer.
    for count in [2, 65_536, 65_537, 262_144, 262_145, u64::MAX] {
        lie(count, 0);
        assert_eq!(init.read(stream, 1), Err(DISK_FAILED), "{count}");
    }
    for count in [0, 3, u64::MAX] {
        lie(count, 0);
        assert_eq!(init.write(stream, b"xy"), Err(DISK_FAILED), "{count}");
    }
    // No kind has these numbers. An open file is no folder.
    for kind in [0, 3] {
        lie(kind, 0);
        assert_eq!(init.look_up("/usb/a"), Err(DISK_FAILED));
    }
    lie(2, 0);
    assert_eq!(init.move_to(stream, 0), Err(DISK_FAILED));
    world.stick().lie = None;
    init.write(stream, b"").unwrap_err();

    // The path as it is written can differ only in case.
    for path in [&b"b"[..], b"\0", b"a/x", b"/a", b"a/", b"\xff", b"a:", b"."] {
        world.stick().wrong_path = Some(path.into());
        assert_eq!(init.look_up("/usb/a"), Err(DISK_FAILED), "{path:?}");
    }
    world.stick().wrong_path = Some(b"A".into());
    init.set_folder("/usb/d").unwrap_err();
    assert_eq!(init.look_up("/usb/a").unwrap().0, FILE);
}

#[test]
fn a_name_can_have_another_length_as_written() {
    // `ſ` has 2 bytes, and is an `S` in upper case. The page does not say how long the path in the
    // buffer is. So this works if a byte 0 follows, and otherwise nothing wrong happens.
    let world = World::with(&["s", "xs/", "xs/a", "xs/aa", "t\u{17f}"]).stay();
    let init = world.init();
    assert_eq!(init.remove("/usb/x\u{17f}/a", FILE), Err(DISK_FAILED));
    assert_eq!(init.look_up("/usb/\u{17f}"), Err(DISK_FAILED));
    assert_eq!(world.paths(), "s t\u{17f} xs/ xs/a xs/aa");
    world.stick().wrong_path = Some(b"xs/a\0".into());
    let (stream, _) = init.open("/usb/x\u{17f}/a", 1).unwrap();
    world.stick().wrong_path = None;
    assert_eq!(init.read(stream, 9), Ok(b"xs/a".to_vec()));
    // A longer one.
    world.stick().wrong_path = Some("t\u{17f}\0".into());
    init.look_up("/usb/ts").unwrap();
}

#[test]
fn a_program_cannot_change_its_paths_while_a_job_runs() {
    // Another Thread of the program could write into its buffer after each job. The server reads
    // the second path after the first job.
    for jobs in 1..4 {
        let world = World::with(&["a", "Open", "d/", "d/b"]).stay();
        let init = world.init();
        init.open("/usb/open", 1).unwrap();
        let program = &programs(world, 1)[0];
        let [old, new] = program.put(["/usb/a", "/usb/d/New"]);
        let renames = program.begin(Request::Rename { old, new });
        for _ in 0..jobs {
            world.step();
        }
        // Both have the same length. The second one is open.
        program.put(["/usb/x", "/usb/.Open"]);
        program.put(["/usb/x", "/usb//Open"]);
        world.settle();
        assert_eq!(renames.result(), Some(Ok(Answer::Rename)), "{jobs}");
        assert_eq!(world.paths(), "Open d/ d/New d/b", "{jobs}");
    }
}

#[test]
fn a_program_cannot_change_the_name_in_a_list_while_a_job_runs() {
    let world = World::with(&["d/", "d/a", "d/b", "d/c"]).stay();
    let program = &programs(world, 1)[0];
    let [path, after] = program.put(["/usb/d", "b"]);
    let lists = program.begin(Request::List { path, after });
    program.put(["/usb/d", "."]);
    world.settle();
    let bytes = 18 + 1;
    let answer = Answer::List { bytes, more: false };
    assert_eq!(lists.result(), Some(Ok(answer)));
}
