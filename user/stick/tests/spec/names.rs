//! Names: upper and lower case, short ones, and those that FAT or Hyle does not allow.

use protocol::Error;
use protocol::files::{DISK_FAILED, EntryKind, How, NOT_EMPTY};

use crate::client::{EMPTY, Files, NEW};
use crate::device::MS;
use crate::fat::{ARCHIVE, Builder, FOLDER, HIDDEN, Kind, LABEL, SYSTEM, read};
use crate::images::{mkfs, plain, small, usual, volume};
use crate::start::{check_later, with_stick};

/// "So `Readme` and `README` are the same file. For this, each character is changed to upper case
/// by the rules of Unicode that hold for all languages"
#[test]
fn case_does_not_differ() {
    let pairs = [
        ("Straße.txt", "STRASSE.TXT"),
        ("éÀö", "ÉàÖ"),
        ("Ωμέγα", "ΩΜΈΓΑ"),
        ("жЖ я", "ЖЖ Я"),
        ("ǆ", "Ǆ"),
        ("ŉx", "ʼNX"),
        ("ﬁ", "FI"),
        ("ı", "I"),
        ("ſ", "s"),
        ("name with space.TXT", "NAME WITH SPACE.txt"),
    ];
    with_stick(usual(), move |files, _, stick| async move {
        for (index, (name, other)) in pairs.into_iter().enumerate() {
            let contents = format!("contents {index}");
            files.copy(name, contents.as_bytes()).await.unwrap();
            let found = files.look_up(other).await;
            assert_eq!(
                found.as_ref().map(|found| &*found.path),
                Ok(name),
                "{other}"
            );
            assert_eq!(files.read_all(other).await.unwrap(), contents.as_bytes());
            // It is there already, so this makes nothing new.
            files.open(other, NEW).await.unwrap();
            assert_eq!(files.make_folder(other).await, Err(Error::AlreadyExists));
            let names = files.names("").await.unwrap();
            assert_eq!(names.len(), 4, "{names:?}");
            assert!(names.iter().any(|written| written == name));
            files.remove(other, EntryKind::File).await.unwrap();
            assert_eq!(files.look_up(name).await, Err(Error::NotFound));
        }
        check_later(&files, &stick).await;
    });
}

/// These only look alike.
#[test]
fn other_characters_differ() {
    with_stick(usual(), |files, _, stick| async move {
        // Turkish letters, an accent of its own, and a wide letter.
        let names = [
            "e\u{301}", "é", "i", "İ", "A", "Ａ", "a b", "a  b", "x", "x.y", "x.y.z",
        ];
        for (index, name) in names.into_iter().enumerate() {
            let contents = [u8::try_from(index).unwrap(); 3];
            files.copy(name, &contents).await.unwrap();
        }
        for (index, name) in names.into_iter().enumerate() {
            let contents = files.read_all(name).await.unwrap();
            assert_eq!(contents, [u8::try_from(index).unwrap(); 3], "{name}");
        }
        assert_eq!(files.names("").await.unwrap().len(), 3 + names.len());
        assert_eq!(
            check_later(&files, &stick).await.nodes.len(),
            4 + names.len()
        );
    });
}

/// Makes a folder on another computer that has names which differ only in their case.
fn with_twins() -> Builder {
    let mut builder = Builder::new(small(Kind::Fat16));
    builder.make_folder("f");
    let folder = builder.folder("f");
    for (name, contents) in [("Name", "first"), ("NAME", "second"), ("name", "third")] {
        builder.add(folder, name, ARCHIVE, contents.as_bytes());
    }
    builder
}

/// "**If a folder has several names that differ only in case,** the one that is written exactly like
/// the path counts. If none is, but several fit, the request fails with `NotFound`. The library
/// itself takes the first that fits. So `stick` […] makes sure that the library would use the same
/// one. Otherwise the request fails with `DiskFailed`, and changes nothing."
#[test]
fn several_names_that_differ_only_in_case() {
    with_stick(plain(with_twins().finish()), |files, _, stick| async move {
        let before = read(&volume(&stick.borrow())).contents();
        assert_eq!(files.names("f").await.unwrap(), ["NAME", "Name", "name"]);
        assert_eq!(files.look_up("f/nAME").await, Err(Error::NotFound));
        assert_eq!(files.read("f/nAME", 0, 9).await, Err(Error::NotFound));
        let error = files.remove("f/nAME", EntryKind::File).await;
        assert_eq!(error, Err(Error::NotFound));

        for (path, contents) in [
            ("f/Name", "first"),
            ("f/NAME", "second"),
            ("f/name", "third"),
        ] {
            match files.look_up(path).await {
                Ok(found) => assert_eq!((&*found.path, found.size), (path, contents.len() as u64)),
                Err(error) => assert_eq!(error, DISK_FAILED),
            }
            match files.read_all(path).await {
                Ok(read) => assert_eq!(read, contents.as_bytes(), "another file than {path}"),
                Err(error) => assert_eq!(error, DISK_FAILED),
            }
        }
        // What the library would do to the first one must not happen to it.
        for path in ["f/NAME", "f/name"] {
            let error = files.write(path, 0, b"XX").await.map(drop);
            assert!(error == Ok(()) || error == Err(DISK_FAILED));
            let new = files.open(path, EMPTY).await.map(drop);
            assert!(new == Ok(()) || new == Err(DISK_FAILED));
            let moved = files.rename(path, "moved").await;
            assert!(moved == Ok(()) || moved == Err(DISK_FAILED));
            let error = files.remove(path, EntryKind::File).await;
            assert!([Ok(()), Err(DISK_FAILED), Err(Error::NotFound)].contains(&error));
            let after = read(&volume(&stick.borrow())).contents();
            for (other, contents) in &before {
                if other != path && !(other == "f/NAME" && path == "f/name") {
                    assert_eq!(
                        after.get(other),
                        Some(contents),
                        "{path} has changed {other}"
                    );
                }
            }
        }
        assert_eq!(files.read_all("f/Name").await.unwrap(), b"first");
    });
}

/// "Only so can `rm` never remove the wrong file": the first of the names can be removed, and then
/// the next one is the first.
#[test]
fn the_first_of_several_names() {
    with_stick(plain(with_twins().finish()), |files, _, stick| async move {
        for (path, left) in [("f/Name", 2), ("f/NAME", 1), ("f/name", 0)] {
            files.remove(path, EntryKind::File).await.unwrap();
            let names = files.names("f").await.unwrap();
            assert_eq!(names.len(), left, "{names:?}");
            assert!(!names.contains(&path[2..].to_owned()));
        }
        check_later(&files, &stick).await;
    });
}

/// The same for folders on the way: nobody must land in the other one.
#[test]
fn several_folders_that_differ_only_in_case() {
    let mut builder = Builder::new(small(Kind::Fat16));
    for (name, contents) in [("Dir", "one"), ("DIR", "two")] {
        let folder = builder.add(0, name, FOLDER, &[]);
        builder.add(folder, "file", ARCHIVE, contents.as_bytes());
    }
    with_stick(plain(builder.finish()), |files, _, stick| async move {
        assert_eq!(files.read_all("Dir/file").await.unwrap(), b"one");
        let second = files.read_all("DIR/file").await;
        assert!(
            second == Ok(b"two".to_vec()) || second == Err(DISK_FAILED),
            "{second:?}"
        );
        assert_eq!(files.read_all("dir/file").await, Err(Error::NotFound));
        assert_eq!(files.open("dir/new", NEW).await, Err(Error::NotFound));
        let new = files.open("DIR/new", NEW).await.map(drop);
        assert!(new == Ok(()) || new == Err(DISK_FAILED));
        let tree = read(&volume(&stick.borrow()));
        assert!(!tree.nodes.contains_key("Dir/new"), "in the wrong folder");
        assert_eq!(tree.nodes.contains_key("DIR/new"), new.is_ok());
    });
}

/// "The short names that FAT keeps next to long ones, such as `ALONGN~1.TEX`, lead to nothing if
/// there is a long one."
#[test]
fn short_names_lead_to_nothing() {
    let mut builder = Builder::new(small(Kind::Fat16));
    let long: Vec<u16> = "a long name.text".encode_utf16().collect();
    builder.add_as(0, &long, *b"ALONGN~1TEX", ARCHIVE, b"long");
    let long: Vec<u16> = "a long folder".encode_utf16().collect();
    let folder = builder.add_as(0, &long, *b"ALONGF~1   ", FOLDER, &[]);
    builder.add_as(folder, &[], *b"IN      TXT", ARCHIVE, b"in");
    builder.add_as(0, &[], *b"SHORT   TXT", ARCHIVE, b"short");
    with_stick(plain(builder.finish()), |files, _, stick| async move {
        for path in ["ALONGN~1.TEX", "alongn~1.tex"] {
            assert_eq!(files.look_up(path).await, Err(Error::NotFound));
            assert_eq!(files.read(path, 0, 1).await, Err(Error::NotFound));
            assert_eq!(files.write(path, 0, b"x").await, Err(Error::NotFound));
            assert_eq!(files.open(path, How::Read).await, Err(Error::NotFound));
            assert_eq!(files.rename(path, "x").await, Err(Error::NotFound));
            let error = files.remove(path, EntryKind::File).await;
            assert_eq!(error, Err(Error::NotFound));
        }
        assert_eq!(files.look_up("ALONGF~1/in.txt").await, Err(Error::NotFound));
        assert_eq!(files.names("ALONGF~1").await, Err(Error::NotFound));
        // Without a long name, the short one is the name.
        assert_eq!(files.read_all("short.txt").await.unwrap(), b"short");
        assert_eq!(files.read_all("a long folder/IN.TXT").await.unwrap(), b"in");
        let names = files.names("").await.unwrap();
        assert_eq!(names, ["SHORT.TXT", "a long folder", "a long name.text"]);

        // Somebody can want a file with exactly this name. It must not become the old one.
        match files.copy("ALONGN~1.TEX", b"mine").await {
            Ok(()) => assert_eq!(files.read_all("alongn~1.tex").await.unwrap(), b"mine"),
            Err(error) => assert_eq!(error, DISK_FAILED),
        }
        assert_eq!(files.read_all("a long name.text").await.unwrap(), b"long");
        check_later(&files, &stick).await;
    });
}

/// New names never get a short one that is there already, however many begin alike.
#[test]
fn many_names_that_begin_alike() {
    with_stick(usual(), |files, _, stick| async move {
        files.make_folder("alike").await.unwrap();
        for number in 0..40 {
            let path = format!("alike/the same beginning {number}.jpeg");
            files.copy(&path, path.as_bytes()).await.unwrap();
        }
        let tree = check_later(&files, &stick).await;
        let nodes = tree.nodes.iter();
        let nodes: Vec<_> = nodes
            .filter(|(path, _)| path.starts_with("alike/"))
            .collect();
        assert_eq!(nodes.len(), 40);
        let shorts: std::collections::BTreeSet<_> =
            nodes.iter().map(|(_, node)| node.short).collect();
        assert_eq!(shorts.len(), 40, "two files have the same short name");
        for (path, node) in nodes {
            assert_eq!(node.data.as_deref(), Some(path.as_bytes()));
        }
    });
}

/// "A name cannot have `"`, `*`, `/`, `:`, `<`, `>`, `?`, `\`, `|` or a character below 32, and
/// cannot end with `.` or a space. The library also refuses the character 127, and those above
/// `U+FFFF`, such as most emojis. Making one like this fails with `NotAllowed`."
#[test]
fn names_that_fat_does_not_allow() {
    with_stick(usual(), |files, _, stick| async move {
        let mut names: Vec<String> = "\"*:<>?\\|\u{7f}\u{1}\u{1f}\n\t😀𝒳"
            .chars()
            .flat_map(|bad| [format!("{bad}"), format!("a{bad}b"), format!("a{bad}")])
            .collect();
        names.extend(["a.", "a ", "a. ", "a .", "...", " ", "a.."].map(String::from));
        for name in &names {
            cannot_be_made(&files, name).await;
            cannot_be_made(&files, &format!("Photos/{name}")).await;
        }
        files.world().sleep(3_000 * MS).await;
        assert_eq!(stick.borrow().disk.changed().count(), 0);
        assert_eq!(files.names("").await.unwrap().len(), 3);
    });
}

/// Nobody can make this name. Those with a character that `files` never sends can also be a wrong
/// argument, because the path is not one.
async fn cannot_be_made(files: &Files, path: &str) {
    let is_expected = |error| {
        matches!(error, Error::NotAllowed)
            || path.contains(':') && matches!(error, Error::InvalidArgument(_))
    };
    let errors = [
        files.make_folder(path).await,
        files.open(path, NEW).await.map(drop),
        files.rename("Readme", path).await,
        files.rename("Photos/One.jpg", path).await,
    ];
    for error in errors {
        assert!(error.is_err_and(is_expected), "{path:?}: {error:?}");
    }
}

/// "A name has at most 255 units of UTF-16, and at most 252 bytes of UTF-8"
#[test]
fn the_longest_names() {
    with_stick(usual(), |files, _, stick| async move {
        let names = ["x".repeat(252), "é".repeat(126), "漢".repeat(84)];
        for name in &names {
            files.copy(name, name.as_bytes()).await.unwrap();
            assert_eq!(files.look_up(name).await.unwrap().path, *name);
        }
        let listed = files.names("").await.unwrap();
        assert!(names.iter().all(|name| listed.contains(name)));
        let folder = "y".repeat(252);
        files.make_folder(&folder).await.unwrap();
        files
            .copy(&format!("{folder}/{folder}"), b"deep")
            .await
            .unwrap();
        let tree = check_later(&files, &stick).await;
        for name in &names {
            assert_eq!(tree.file(name), Some(name.as_bytes()));
        }
        assert_eq!(tree.file(&format!("{folder}/{folder}")), Some(&b"deep"[..]));
    });
}

/// "What has a longer name on the stick, or one that `files` does not allow, does not appear in a
/// list. A folder that still holds such a one is `NotEmpty`."
#[test]
fn names_that_hyle_does_not_show() {
    let long = "漢".repeat(255);
    let names = [
        &*long,
        &"x".repeat(253),
        &"é".repeat(127),
        "a:b",
        "a/b",
        "\u{1}\0",
    ];
    for name in names {
        let mut builder = Builder::new(small(Kind::Fat16));
        builder.make_folder("f").file("f/good", b"good");
        let folder = builder.folder("f");
        builder.add(folder, name, ARCHIVE, b"hidden");
        with_stick(plain(builder.finish()), move |files, _, stick| async move {
            let before = read(&volume(&stick.borrow())).contents();
            let listed = files.names("f").await.unwrap();
            // The last name ends before its 0, so it is an ordinary one for FAT.
            assert!(
                listed == ["good"] || listed == ["\u{1}", "good"],
                "{listed:?}"
            );
            let error = files.remove("f", EntryKind::Folder).await;
            assert_eq!(error, Err(NOT_EMPTY));
            files.remove("f/good", EntryKind::File).await.unwrap();
            let error = files.remove("f", EntryKind::Folder).await;
            assert_eq!(error, Err(NOT_EMPTY));
            files.make_folder("other").await.unwrap();
            assert_eq!(files.rename("other", "f").await, Err(NOT_EMPTY));
            // The folder itself can move, with everything in it.
            files.rename("f", "g").await.unwrap();
            let after = read(&volume(&stick.borrow())).contents();
            assert_eq!(after.len(), before.len());
            let hidden = after
                .iter()
                .find(|(path, _)| path.starts_with("g/") && !path.ends_with("/good"));
            assert_eq!(hidden.unwrap().1.as_deref(), Some(&b"hidden"[..]));
        });
    }
}

/// "The label of the stick does not appear either."
#[test]
fn the_label_is_hidden() {
    for (kib, words) in [
        (4_096, "-F 16 -s 1 -n MYSTICK"),
        (34 << 10, "-F 32 -s 1 -n MYSTICK"),
    ] {
        with_stick(plain(mkfs(kib, words)), |files, _, stick| async move {
            assert_eq!(files.names("").await.unwrap(), Vec::<String>::new());
            assert_eq!(files.look_up("MYSTICK").await, Err(Error::NotFound));
            let error = files.remove("mystick", EntryKind::File).await;
            assert_eq!(error, Err(Error::NotFound));
            files.copy("mystick", b"a file").await.unwrap();
            assert_eq!(files.names("").await.unwrap(), ["mystick"]);
            let tree = check_later(&files, &stick).await;
            assert_eq!(tree.label, Some(*b"MYSTICK    "));
            assert_eq!(tree.file("mystick"), Some(&b"a file"[..]));
        });
    }
}

/// Files that other systems hide are files all the same.
#[test]
fn hidden_files_appear() {
    let mut builder = Builder::new(small(Kind::Fat16));
    builder.add(
        0,
        "System Volume Information",
        FOLDER | HIDDEN | SYSTEM,
        &[],
    );
    builder.add(0, ".Trash", ARCHIVE | HIDDEN, b"trash");
    builder.add_as(0, &[], *b"LABEL      ", LABEL, &[]);
    with_stick(plain(builder.finish()), |files, _, _| async move {
        let names = files.names("").await.unwrap();
        assert_eq!(names, [".Trash", "System Volume Information"]);
        assert_eq!(files.read_all(".trash").await.unwrap(), b"trash");
    });
}
