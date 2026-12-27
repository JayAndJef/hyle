//! `fetch -o` with files that exist, and in places where nothing can be written.

use protocol::Error;
use protocol::files::{self, DISK_FAILED, FULL};
use protocol::network::RESET;
use protocol::streams;

use crate::net::{After, OLD, Online, Reply, in_pieces, page, reply};
use crate::world::{World, ran};

/// What is in the folder.
fn files(online: &Online) -> Vec<(String, String)> {
    online.world.tree("/home")
}

#[test]
fn a_whole_page_takes_the_place_of_the_old_file() {
    let online = Online::saying(page("text"));
    assert_eq!(online.run("fetch -o old 10.0.2.2/"), ran(0, "", ""));
    assert_eq!(files(&online), [("old".into(), "text".into())]);
    // Once more, because nothing may be left that is in the way.
    assert_eq!(online.run("fetch -o old 10.0.2.2/"), ran(0, "", ""));
    assert_eq!(online.run("fetch -o /home/new 10.0.2.2/"), ran(0, "", ""));
    assert_eq!(files(&online).len(), 2);
}

#[test]
fn the_old_file_is_whole_until_the_page_is_there() {
    let online = Online::saying("");
    let folder = online.world.files();
    // Looks at the files whenever a piece of the page arrives.
    online.net().site = Box::new(move |_, _| {
        let text = page(&"x".repeat(3_000));
        let pieces: Vec<Vec<u8>> = text.as_bytes().chunks(100).map(Into::into).collect();
        let looks = pieces.into_iter().inspect(move |_| {
            assert_eq!(folder.read_all("/home/old").unwrap(), OLD.as_bytes());
        });
        Reply {
            pieces: Box::new(looks),
            after: After::End,
        }
    });
    assert_eq!(online.run("fetch -o old 10.0.2.2/"), ran(0, "", ""));
    assert_eq!(files(&online), [("old".into(), "x".repeat(3_000))]);
}

#[test]
fn a_failed_try_is_not_in_the_way_of_the_next_one() {
    // The page names only Ctrl+C as a reason for a file that stays.
    for broken in [
        "HTTP/1.1 200 OK\r\nContent-Length: 9\r\n\r\ntext",
        "HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\nx",
        "HTTP/1.1 404 Not Found\r\n\r\n",
        "",
    ] {
        let online = Online::saying(broken);
        online.fails("fetch -o old 10.0.2.2/");
        online.fails("fetch -o new 10.0.2.2/");
        assert_eq!(files(&online), [("old".into(), OLD.into())], "{broken:?}");
        online.net().site = Box::new(|_, _| reply(page("whole")));
        assert_eq!(online.run("fetch -o old 10.0.2.2/"), ran(0, "", ""));
        assert_eq!(files(&online), [("old".into(), "whole".into())]);
    }
}

#[test]
fn what_an_earlier_try_has_left_stays() {
    for path in ["old", "new"] {
        for left in [".new", ".new/", ".new/deep"] {
            let online = Online::saying(page("text"));
            online.world.add(&format!("{path}{left}"));
            let before = files(&online);
            online.fails(&format!("fetch -o {path} 10.0.2.2/"));
            assert_eq!(files(&online), before, "{path}{left}");
        }
    }
}

#[test]
fn places_where_nothing_can_be_written() {
    let long = "l".repeat(249);
    for place in [
        "folder", "folder/", "none/new", "old/new", "/bin/new", "/bin/ls", "/", ".", "..", "''",
        "new/", &long,
    ] {
        let online = Online::saying(page("text"));
        online.world.add("folder/inner");
        let before = files(&online);
        online.fails(&format!("fetch -o {place} 10.0.2.2/"));
        assert_eq!(files(&online), before, "{place}");
    }
    // With 248, there is still room for `.new`.
    let online = Online::saying(page("text"));
    assert_eq!(
        online.run(&format!("fetch -o {} 10.0.2.2/", &long[1..])),
        ran(0, "", "")
    );
    // Somebody who may only read.
    let online = Online::saying(page("text"));
    online.world.forbid_changes();
    online.fails("fetch -o old 10.0.2.2/");
    assert_eq!(files(&online), [("old".into(), OLD.into())]);
}

#[test]
fn a_file_server_that_fails_at_any_step() {
    // It takes four requests to write.
    let body = "x".repeat(800_000);
    let steps = [
        (files::NUMBER.get(), files::OPEN),
        (files::NUMBER.get(), files::RENAME),
        (streams::NUMBER.get(), streams::WRITE),
    ];
    for (protocol, operation) in steps {
        for error in [FULL, DISK_FAILED, Error::Gone] {
            for after in 0..100 {
                let online = Online::saying(page(&body));
                online.world.refuse(protocol, operation, after, error);
                let (result, out, errors) = online.run_bytes("fetch -o old 10.0.2.2/");
                assert_eq!(out, b"");
                let old = online.world.read("old");
                if result == 0 {
                    // There were fewer such requests.
                    let least = if operation == streams::WRITE { 4 } else { 1 };
                    assert!(after >= least, "{operation}: {after}");
                    assert!(old == body.as_bytes());
                    break;
                }
                assert_eq!(result, 1);
                assert!(errors.starts_with("fetch: "), "{errors}");
                assert_eq!(old, OLD.as_bytes(), "{operation} {after}");
            }
        }
    }
}

#[test]
fn on_a_stick() {
    let online = Online::with(World::with_stick(&["a", "b.new"]), |_, _| {
        reply(page("text"))
    });
    assert_eq!(online.run("fetch -o /usb/a 10.0.2.2/"), ran(0, "", ""));
    assert_eq!(online.world.read("/usb/a"), b"text");
    // The same file, because only the case differs.
    online.net().site = Box::new(|_, _| reply(page("other")));
    assert_eq!(online.run("fetch -o /usb/A 10.0.2.2/"), ran(0, "", ""));
    assert_eq!(online.world.read("/usb/a"), b"other");
    online.fails("fetch -o /usb/B 10.0.2.2/");
    assert_eq!(online.world.tree("/usb").len(), 2);
    assert_eq!(online.world.read("/usb/b.new"), b"b.new");
    online.net().site = Box::new(|_, _| in_pieces(&page("broken")[..42], 40, After::Fails(RESET)));
    online.fails("fetch -o /usb/a 10.0.2.2/");
    assert_eq!(online.world.tree("/usb").len(), 2);
    assert_eq!(online.world.read("/usb/a"), b"other");
}
