//! Errors, recoveries and the reasons of a stick.

use protocol::disk::{DISK_FAILED, READ_ONLY};

use crate::image::{Image, LINUX};
use crate::serving::{Served, serve, serve_image};
use crate::stick::*;
use crate::world::MS;

/// Everything after which only a reset helps.
const LOST: [Trouble; 14] = [
    Trouble::RefuseCommand,
    Trouble::RefuseStatus(2),
    Trouble::Status(2),
    Trouble::Status(3),
    Trouble::Status(0xff),
    Trouble::StatusLength(12),
    Trouble::StatusLength(1),
    Trouble::WrongSignature,
    Trouble::WrongNumber,
    Trouble::Line(Part::Command),
    Trouble::Line(Part::Data),
    Trouble::Line(Part::Status),
    Trouble::Lost(Part::Data),
    Trouble::Hang(Part::Status),
];

/// "It recovers, looks at the table again, and tries the command once more."
#[test]
fn after_an_error_on_the_line_it_tries_once_more() {
    for trouble in LOST {
        for code in [READ, WRITE] {
            for is_loud in [false, true] {
                let change = move |stick: &mut Stick| stick.tells_of_reset = is_loud;
                serve(change, move |served| async move {
                    let Served { stick, files, .. } = &served;
                    stick.borrow_mut().fail(code, 0, 1, trouble);
                    let answer = if code == READ {
                        files.read(7, 16).await
                    } else {
                        files.write(7, 16).await
                    };
                    assert_eq!(answer, Ok(()), "{trouble:?} at {code:#x}");
                    assert_eq!(stick.borrow().resets.len(), 1, "{trouble:?} at {code:#x}");
                    files.assert_works().await;
                });
            }
        }
    }
}

/// "If the second attempt fails in the same way, it gives the stick up."
#[test]
fn after_two_errors_it_gives_the_stick_up() {
    for trouble in LOST {
        for code in [READ, WRITE] {
            serve(
                |_| {},
                move |served| async move {
                    let Served {
                        world,
                        stick,
                        files,
                        ..
                    } = &served;
                    stick.borrow_mut().fail(code, 0, 2, trouble);
                    let answer = if code == READ {
                        files.read(7, 16).await
                    } else {
                        files.write(7, 16).await
                    };
                    assert_eq!(answer, Err(DISK_FAILED), "{trouble:?} at {code:#x}");
                    world.settle().await;
                    let left = stick.borrow().left.map(|(_, left)| left);
                    assert_eq!(left, Some(Left::Forgotten), "{trouble:?} at {code:#x}");
                    files.assert_gone().await;
                },
            );
        }
    }
}

/// Two errors in different requests are two first attempts.
#[test]
fn errors_in_two_requests_do_not_add_up() {
    serve(
        |_| {},
        |served| async move {
            let Served { stick, files, .. } = &served;
            for _ in 0..5 {
                stick.borrow_mut().fail(WRITE, 0, 1, Trouble::WrongNumber);
                files.write(0, 1).await.unwrap();
                stick
                    .borrow_mut()
                    .fail(READ, 0, 1, Trouble::Lost(Part::Data));
                files.read(0, 1).await.unwrap();
            }
            assert_eq!(stick.borrow().resets.len(), 10);
            assert!(files.flush().await.is_err());
            files.assert_works().await;
        },
    );
}

#[test]
fn a_recovery_that_fails_is_the_end() {
    for code in [READ, WRITE] {
        serve(
            |_| {},
            move |served| async move {
                let Served {
                    world,
                    stick,
                    files,
                    ..
                } = &served;
                stick.borrow_mut().can_reset = false;
                stick.borrow_mut().fail(code, 0, 1, Trouble::WrongNumber);
                assert_eq!(
                    files.write(0, 1).await.and(files.read(0, 1).await),
                    Err(DISK_FAILED)
                );
                world.settle().await;
                files.assert_gone().await;
            },
        );
    }
}

/// "An error that only concerns a sector, such as one that cannot be read, fails only this
/// request."
#[test]
fn a_bad_sector_fails_one_request() {
    serve(
        |stick| stick.bad_sectors = 2_880..2_881,
        |served| async move {
            let Served { stick, files, .. } = &served;
            for _ in 0..5 {
                assert_eq!(files.read(50, 16).await, Err(DISK_FAILED));
                files.read(50, 10).await.unwrap();
                files.read(61, 16).await.unwrap();
            }
            stick
                .borrow_mut()
                .fail(WRITE, 0, 3, Trouble::Fail((3, 0x0c)));
            for _ in 0..3 {
                assert_eq!(files.write(9, 1).await, Err(DISK_FAILED));
            }
            assert_eq!(files.flush().await, Err(DISK_FAILED));
            files.assert_works().await;
            assert!(stick.borrow().resets.is_empty());
        },
    );
}

/// First an error on the line, then one of a sector: the second attempt has not failed "in the same
/// way".
#[test]
fn a_bad_sector_after_an_error_on_the_line() {
    serve(
        |_| {},
        |served| async move {
            let Served { stick, files, .. } = &served;
            stick.borrow_mut().fail(WRITE, 0, 1, Trouble::WrongNumber);
            stick
                .borrow_mut()
                .fail(WRITE, 1, 1, Trouble::Fail((3, 0x0c)));
            assert_eq!(files.write(0, 1).await, Err(DISK_FAILED));
            assert_eq!(files.flush().await, Err(DISK_FAILED));
            files.assert_works().await;
        },
    );
}

/// "The data is refused: clears this endpoint, and receives the status."
#[test]
fn refused_data_needs_no_reset() {
    for moved in [0, 512, 4_096] {
        serve(
            |stick| stick.refuses_missing = true,
            move |served| async move {
                let Served { stick, files, .. } = &served;
                for code in [READ, WRITE] {
                    let trouble = Trouble::RefuseData(moved, Some(UNREADABLE));
                    stick.borrow_mut().fail(code, 0, 1, trouble);
                }
                assert_eq!(files.read(0, 2).await, Err(DISK_FAILED));
                assert_eq!(files.write(0, 2).await, Err(DISK_FAILED));
                assert!(files.flush().await.is_err());
                files.assert_works().await;
                assert!(stick.borrow().resets.is_empty());
            },
        );
    }
}

#[test]
fn a_short_read_brings_nothing_wrong() {
    for trouble in [
        Trouble::Less(1),
        Trouble::Less(512),
        Trouble::Less(8_192),
        Trouble::Missing(1),
        Trouble::Missing(4_096),
        Trouble::Missing(u32::MAX),
        Trouble::RefuseData(4_096, None),
    ] {
        serve(
            |_| {},
            move |served| async move {
                let Served { stick, files, .. } = &served;
                stick.borrow_mut().fail(READ, 0, 1, trouble);
                assert_eq!(files.read(0, 2).await, Err(DISK_FAILED), "{trouble:?}");
                files.assert_works().await;
            },
        );
    }
}

/// "The command was not carried out, and is repeated after the two steps above."
#[test]
fn an_error_about_an_earlier_command() {
    let senses = [
        (3, 0x0c),
        (4, 0x44),
        (1, 0x17),
        UNREADABLE,
        UNKNOWN_COMMAND,
        NOT_READY_YET,
    ];
    for (format, sense) in senses
        .iter()
        .flat_map(|sense| [(0x71, *sense), (0x73, *sense)])
    {
        for code in [READ, WRITE] {
            let test = move |served: Served| async move {
                let Served { stick, files, .. } = &served;
                let trouble = Trouble::Deferred(format, sense);
                stick.borrow_mut().fail(code, 0, 1, trouble);
                let answer = if code == READ {
                    files.read(0, 1).await
                } else {
                    files.write(0, 1).await
                };
                // The stick checks that the table is read before the second attempt.
                assert_eq!(answer, Ok(()), "{format:#x} {sense:x?} at {code:#x}");
                assert!(stick.borrow().resets.is_empty());
                // "After an error about an earlier command, the `flush` fails in any case."
                assert_eq!(files.flush().await, Err(DISK_FAILED), "{sense:x?}");
                files.assert_works().await;
            };
            serve(|_| {}, test);
        }
    }
}

/// "It has started again: the command is repeated, after the two steps above."
#[test]
fn a_restart_is_no_failed_attempt() {
    for code in [READ, WRITE] {
        serve(
            |_| {},
            move |served| async move {
                let Served { stick, files, .. } = &served;
                stick
                    .borrow_mut()
                    .fail(code, 0, 1, Trouble::Fail(RESTARTED));
                let tables = stick.borrow().commands.len();
                let answer = if code == READ {
                    files.read(0, 1).await
                } else {
                    files.write(0, 1).await
                };
                assert_eq!(answer, Ok(()));
                let commands = stick.borrow().commands[tables..].to_vec();
                assert!(
                    commands
                        .iter()
                        .any(|command| command.first == 0 && command.code == READ),
                    "it has not read the table again: {commands:?}"
                );
                assert!(stick.borrow().resets.is_empty());
                files.assert_works().await;
            },
        );
    }
}

/// A restart does not use up the one attempt that an error on the line leaves.
#[test]
fn a_restart_after_an_error_on_the_line() {
    serve(
        |stick| stick.tells_of_reset = true,
        |served| async move {
            let Served {
                world,
                stick,
                files,
                ..
            } = &served;
            for code in [READ, WRITE] {
                stick.borrow_mut().fail(code, 0, 1, Trouble::WrongNumber);
                stick.borrow_mut().restart(world.now());
                stick
                    .borrow_mut()
                    .fail(code, 1, 1, Trouble::Fail(RESTARTED));
            }
            files.read(0, 1).await.unwrap();
            files.write(0, 1).await.unwrap();
        },
    );
}

/// "Its card may have been changed, or there is none: the stick is gone, also with the same table."
#[test]
fn a_changed_card_is_the_end() {
    for sense in [CARD_CHANGED, NO_CARD] {
        for code in [READ, WRITE, SYNCHRONIZE] {
            serve(
                |_| {},
                move |served| async move {
                    let Served {
                        world,
                        stick,
                        files,
                        ..
                    } = &served;
                    files.assert_works().await;
                    stick.borrow_mut().fail(code, 0, 1, Trouble::Fail(sense));
                    let answer = match code {
                        READ => files.read(0, 1).await,
                        WRITE => files.write(0, 1).await,
                        _ => files.flush().await,
                    };
                    assert_eq!(answer, Err(DISK_FAILED), "{sense:x?} at {code:#x}");
                    let orders = stick.borrow().orders;
                    world.sleep(100).await;
                    files.assert_gone().await;
                    assert_eq!(stick.borrow().orders, orders);
                },
            );
        }
    }
}

/// The same, while it reads the table after a recovery.
#[test]
fn a_changed_card_during_a_recovery() {
    for sense in [CARD_CHANGED, NO_CARD] {
        serve(
            |_| {},
            move |served| async move {
                let Served { stick, files, .. } = &served;
                stick.borrow_mut().fail(WRITE, 0, 1, Trouble::WrongNumber);
                stick
                    .borrow_mut()
                    .fail(READ_TABLE, 0, 1, Trouble::Fail(sense));
                assert_eq!(files.write(0, 1).await, Err(DISK_FAILED));
                assert_eq!(stick.borrow().count(WRITE), 1);
                served.world.settle().await;
                files.assert_gone().await;
            },
        );
    }
}

/// "Anything else with 6: this request fails. The two steps above come before the next one."
#[test]
fn another_attention_fails_one_request() {
    for sense in [(6, 0x2a), (6, 0x3f), (6, 0), (6, 0x2f)] {
        for code in [READ, WRITE] {
            serve(
                |_| {},
                move |served| async move {
                    let Served { stick, files, .. } = &served;
                    stick.borrow_mut().fail(code, 0, 1, Trouble::Fail(sense));
                    let answer = if code == READ {
                        files.read(0, 1).await
                    } else {
                        files.write(0, 1).await
                    };
                    assert_eq!(answer, Err(DISK_FAILED), "{sense:x?}");
                    // The stick checks that the table is read before each of these.
                    if code == READ {
                        files.write(4, 1).await.unwrap();
                    }
                    let _ = files.flush().await;
                    files.assert_works().await;
                },
            );
        }
    }
}

/// "If they differ, or cannot be read, the stick is gone. Otherwise a write could land on a card
/// that somebody has changed."
#[test]
fn another_table_after_a_recovery_is_the_end() {
    type Change = fn(&mut Image);
    let changes: [(&str, Change); 9] = [
        ("the number of the disk", |image| image.disk[15] ^= 1),
        ("the number of the partition", |image| {
            image.home().id[0] ^= 1
        }),
        ("the type", |image| image.home().kind = LINUX),
        ("the first sector", |image| image.home().first += 8),
        ("the last sector", |image| image.home().last -= 8),
        ("one sector at the end", |image| image.home().last -= 1),
        ("no table", |image| image.end = [0, 0]),
        ("a damaged header", |image| image.header_error = 4),
        ("a damaged list", |image| image.list_error = 4),
    ];
    for (name, change) in changes {
        for (code, trouble) in [
            (WRITE, Trouble::Lost(Part::Status)),
            (READ, Trouble::Line(Part::Command)),
            (WRITE, Trouble::Fail(RESTARTED)),
            (WRITE, Trouble::Fail(OTHER_ATTENTION)),
            (WRITE, Trouble::Deferred(0x71, (3, 0x0c))),
        ] {
            serve(
                |_| {},
                move |served| async move {
                    let Served {
                        world,
                        stick,
                        files,
                        ..
                    } = &served;
                    // From this trouble on, there is another table.
                    let mut image = Image::new(512);
                    change(&mut image);
                    stick.borrow_mut().swap_later(image.build());
                    let writes = stick.borrow().count(WRITE);
                    stick.borrow_mut().fail(code, 0, 1, trouble);
                    println!("{name}, {trouble:?} at {code:#x}");
                    let begun = if code == READ {
                        files.begin_read(0, 1, 0).await
                    } else {
                        files.begin_write(0, 1, 0).await
                    };
                    begun.unwrap();
                    assert_eq!(files.finish(0).await, Err(DISK_FAILED), "{name}");
                    // Whatever comes next must not reach it.
                    let _ = files.begin_write(1, 1, 1).await;
                    world.sleep(100).await;
                    files.assert_gone().await;
                    assert!(stick.borrow().count(WRITE) <= writes + 1, "{name}");
                },
            );
        }
    }
}

#[test]
fn a_table_that_cannot_be_read_again_is_the_end() {
    for sectors in [0..1, 1..2, 2..3, 33..34] {
        serve(
            |_| {},
            move |served| async move {
                let Served {
                    world,
                    stick,
                    files,
                    ..
                } = &served;
                stick.borrow_mut().bad_sectors = sectors;
                files.write(0, 1).await.unwrap();
                stick.borrow_mut().fail(WRITE, 0, 1, Trouble::WrongNumber);
                assert_eq!(files.write(0, 1).await, Err(DISK_FAILED));
                world.settle().await;
                files.assert_gone().await;
            },
        );
    }
}

/// A partition can go away from the table without harm to this one.
#[test]
fn another_partition_may_change() {
    serve(
        |_| {},
        |served| async move {
            let Served { stick, files, .. } = &served;
            stick
                .borrow_mut()
                .fail(READ, 0, 1, Trouble::Fail(RESTARTED));
            files.read(0, 1).await.unwrap();
            files.assert_works().await;
        },
    );
}

/// "It is protected against writing."
#[test]
fn a_stick_that_becomes_protected() {
    serve(
        |_| {},
        |served| async move {
            let Served { stick, files, .. } = &served;
            files.assert_works().await;
            stick.borrow_mut().is_protected = true;
            served
                .world
                .judge()
                .excuse(served.world.now(), "it is protected now");
            assert_eq!(files.write(0, 1).await, Err(DISK_FAILED));
            // "`size` says so too, whenever `stick-disk` learns it."
            assert_eq!(files.size().await, Ok((100, false)));
            assert_eq!(files.write(0, 1).await, Err(READ_ONLY));
            files.read(0, 5).await.unwrap();
            assert!(stick.borrow().left.is_none());
        },
    );
}

/// "2 with `0x04`: tries again every 100 ms, up to the 5 seconds."
#[test]
fn a_stick_that_gets_ready_again() {
    for code in [READ, WRITE] {
        serve(
            |_| {},
            move |served| async move {
                let Served {
                    world,
                    stick,
                    files,
                    ..
                } = &served;
                stick
                    .borrow_mut()
                    .fail(code, 0, 10, Trouble::Fail(NOT_READY_YET));
                let since = world.now();
                let answer = if code == READ {
                    files.read(0, 1).await
                } else {
                    files.write(0, 1).await
                };
                println!(
                    "not ready 10 times at {code:#x}: {answer:?}, {} ms",
                    (world.now() - since) / MS
                );
                stick.borrow_mut().stop_failing();
                let _ = files.flush().await;
                files.assert_works().await;
            },
        );
    }
}

/// Sectors of 4,096 bytes, where one command has fewer of them.
#[test]
fn large_sectors_recover_too() {
    for trouble in LOST {
        serve_image(
            &Image::new(4096),
            |_| {},
            move |served| async move {
                let Served { stick, files, .. } = &served;
                stick.borrow_mut().fail(WRITE, 0, 1, trouble);
                files.write(99, 1).await.unwrap();
                files.flush().await.unwrap();
                stick.borrow_mut().fail(READ, 0, 1, trouble);
                files.read(84, 16).await.unwrap();
            },
        );
    }
}

/// A stick that says again and again that it has started. Nobody waits for longer than 20 seconds,
/// which [`crate::files::ask`] checks.
#[test]
fn a_stick_that_starts_again_and_again() {
    serve(
        |_| {},
        |served| async move {
            let Served { stick, files, .. } = &served;
            stick
                .borrow_mut()
                .fail(WRITE, 0, 100_000, Trouble::Fail(RESTARTED));
            assert_eq!(files.write(0, 1).await, Err(DISK_FAILED));
        },
    );
}
