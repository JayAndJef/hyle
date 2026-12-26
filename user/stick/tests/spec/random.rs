//! Random steps on a stick, compared with a simple model.

use std::collections::BTreeMap;

use protocol::files::{EntryKind, FULL, IS_A_FOLDER, NOT_A_FOLDER, NOT_EMPTY};
use protocol::stick::END;
use protocol::{Argument, Error};

use crate::client::{EMPTY, Files, NEW};
use crate::device::MS;
use crate::driver::Handle;
use crate::images::{mkfs, pattern, with_sector};
use crate::start::{check_later, with_stick};

/// Numbers that look random, and are the same each time.
#[derive(Clone, Debug)]
pub struct Random(u64);

impl Random {
    pub fn new(seed: u64) -> Self {
        Self(seed.wrapping_mul(0x9e37_79b9_7f4a_7c15) ^ 0x1234_5678_9abc_def1)
    }

    pub fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }

    pub fn below(&mut self, end: usize) -> usize {
        usize::try_from(self.next() >> 8).unwrap() % end
    }
}

/// What the model knows of a path: how it is written, and the contents of a file.
type Model = BTreeMap<String, (String, Option<Vec<u8>>)>;

/// Two paths are the same if this is.
fn key(path: &str) -> String {
    path.to_uppercase()
}

fn parent(path: &str) -> &str {
    path.rsplit_once('/').map_or("", |(parent, _)| parent)
}

/// Checks that everything on the way to a path is a folder.
fn way(model: &Model, path: &str) -> Result<(), Error> {
    let ends = path.match_indices('/').map(|(place, _)| place);
    for end in ends {
        match model.get(&key(&path[..end])) {
            None => return Err(Error::NotFound),
            Some((_, Some(_))) => return Err(NOT_A_FOLDER),
            Some((_, None)) => {}
        }
    }
    Ok(())
}

/// Returns how a new path is written: the folders as they are, and the name as it is wanted.
fn written(model: &Model, path: &str) -> String {
    match path.rsplit_once('/') {
        Some((parent, name)) => format!("{}/{name}", model[&key(parent)].0),
        None => path.to_owned(),
    }
}

fn children(model: &Model, path: &str) -> usize {
    let path = key(path);
    let all = model.keys().filter(|other| !other.is_empty());
    all.filter(|other| parent(other) == path && **other != path)
        .count()
}

fn rename(model: &mut Model, path: &str, new: &str) -> Result<(), Error> {
    way(model, path)?;
    way(model, new)?;
    let (old_path, old) = model.get(&key(path)).cloned().ok_or(Error::NotFound)?;
    let (own, other) = (key(path), key(new));
    if own != other {
        if old.is_none() && other.starts_with(&format!("{own}/")) {
            return Err(Error::InvalidArgument(Argument::Word2));
        }
        match (&old, model.get(&other).map(|(_, contents)| contents)) {
            (_, None) => {}
            (Some(_), Some(None)) => return Err(IS_A_FOLDER),
            (None, Some(Some(_))) => return Err(NOT_A_FOLDER),
            (None, Some(None)) if children(model, new) != 0 => return Err(NOT_EMPTY),
            _ => {}
        }
        model.remove(&other);
    }
    let new = written(model, new);
    let all = std::mem::take(model);
    for (place, (path, contents)) in all {
        let moved = path.strip_prefix(&old_path);
        let moved = moved.filter(|rest| rest.is_empty() || rest.starts_with('/'));
        match moved {
            Some(rest) => {
                let path = format!("{new}{rest}");
                model.insert(key(&path), (path, contents));
            }
            None => {
                model.insert(place, (path, contents));
            }
        }
    }
    Ok(())
}

/// Returns a random path. There are few names, so many paths exist, in another case.
fn path(random: &mut Random) -> String {
    let names = [
        "a",
        "Docs",
        "long file name.txt",
        "ÄÖü",
        "X.Y",
        "b",
        "B2",
        "read me first",
    ];
    let mut path = String::new();
    for depth in 0..=random.below(3) {
        if depth > 0 {
            path.push('/');
        }
        let name = names[random.below(names.len())];
        match random.below(4) {
            0 => path.push_str(&name.to_uppercase()),
            1 => path.push_str(&name.to_lowercase()),
            _ => path.push_str(name),
        }
    }
    path
}

async fn step(files: &Files, model: &mut Model, random: &mut Random) {
    let path = path(random);
    let own = key(&path);
    let there = way(model, &path).map(|()| model.get(&own).cloned());
    match random.below(12) {
        0 | 1 => {
            let expected = match &there {
                Err(error) => Err(*error),
                Ok(Some(_)) => Err(Error::AlreadyExists),
                Ok(None) => Ok(()),
            };
            assert_eq!(files.make_folder(&path).await, expected, "{path}");
            if expected.is_ok() {
                model.insert(own, (written(model, &path), None));
            }
        }
        2..=4 => {
            let data = pattern(
                [0, 1, 511, 512, 4_097, 70_000][random.below(6)],
                random.below(99),
            );
            let expected = match &there {
                Err(error) => Err(*error),
                Ok(Some((_, None))) => Err(IS_A_FOLDER),
                Ok(_) => Ok(()),
            };
            let result = files.copy(&path, &data).await;
            assert_eq!(result, expected, "{path}");
            if expected.is_ok() {
                let name = match there {
                    Ok(Some((written, _))) => written,
                    _ => written(model, &path),
                };
                model.insert(own, (name, Some(data)));
            }
        }
        5 | 6 => {
            let data = pattern(1 + random.below(3_000), random.below(99));
            let is_end = random.below(2) == 0;
            let position = if is_end {
                END
            } else {
                random.below(9_000) as u64
            };
            let result = files.write(&path, position, &data).await;
            match there {
                Err(error) => assert_eq!(result, Err(error), "{path}"),
                Ok(None) => assert_eq!(result, Err(Error::NotFound), "{path}"),
                Ok(Some((_, None))) => assert_eq!(result, Err(IS_A_FOLDER), "{path}"),
                Ok(Some((name, Some(mut contents)))) => {
                    let start = if is_end {
                        contents.len()
                    } else {
                        usize::try_from(position).unwrap()
                    };
                    let end = contents.len().max(start + data.len());
                    contents.resize(end, 0);
                    contents[start..start + data.len()].copy_from_slice(&data);
                    assert_eq!(result, Ok((data.len() as u64, end as u64)), "{path}");
                    model.insert(own, (name, Some(contents)));
                }
            }
        }
        7 => {
            let is_folder = random.below(2) == 0;
            let kind = if is_folder {
                EntryKind::Folder
            } else {
                EntryKind::File
            };
            let expected = match &there {
                Err(error) => Err(*error),
                Ok(None) => Err(Error::NotFound),
                Ok(Some((_, None))) if !is_folder => Err(IS_A_FOLDER),
                Ok(Some((_, Some(_)))) if is_folder => Err(NOT_A_FOLDER),
                Ok(Some((_, None))) if children(model, &path) != 0 => Err(NOT_EMPTY),
                Ok(Some(_)) => Ok(()),
            };
            assert_eq!(files.remove(&path, kind).await, expected, "{path}");
            if expected.is_ok() {
                model.remove(&own);
            }
        }
        8 | 9 => {
            let new = self::path(random);
            let expected = rename(model, &path, &new);
            assert_eq!(files.rename(&path, &new).await, expected, "{path} to {new}");
        }
        10 => {
            let result = files.names(&path).await;
            match there {
                Err(error) => assert_eq!(result, Err(error), "{path}"),
                Ok(None) => assert_eq!(result, Err(Error::NotFound), "{path}"),
                Ok(Some((_, Some(_)))) => assert_eq!(result, Err(NOT_A_FOLDER), "{path}"),
                Ok(Some((_, None))) => assert_eq!(result.unwrap().len(), children(model, &path)),
            }
        }
        _ => {
            let result = files.look_up(&path).await;
            match there {
                Err(error) => assert_eq!(result, Err(error), "{path}"),
                Ok(None) => assert_eq!(result, Err(Error::NotFound), "{path}"),
                Ok(Some((name, contents))) => {
                    let found = result.unwrap();
                    assert_eq!((&found.path, found.is_folder), (&name, contents.is_none()));
                    let size = contents.map_or(0, |contents| contents.len() as u64);
                    assert_eq!(found.size, size, "{path}");
                }
            }
        }
    }
}

async fn compare(files: &Files, stick: &Handle, model: &Model) {
    let tree = check_later(files, stick).await;
    let model: BTreeMap<_, _> = model.values().cloned().collect();
    let found = tree.contents();
    assert!(
        found.keys().eq(model.keys()),
        "{:?}, {:?}",
        found.keys(),
        model.keys()
    );
    for (path, contents) in &model {
        assert!(found[path] == *contents, "{path} differs");
    }
}

/// Everything together, for all kinds of FAT and all sizes of sectors and clusters.
#[test]
fn random_steps() {
    let images = [
        (512, 2_048, "-F 12 -s 1"),
        (512, 8_192, "-F 12 -s 8"),
        (512, 8_192, "-F 16 -s 2"),
        (512, 34 << 10, "-F 32 -s 1"),
        (2_048, 10 << 10, "-F 16 -s 1 -S 2048"),
        (4_096, 6 << 10, "-F 12 -s 1 -S 4096"),
    ];
    for (index, (sector, kib, words)) in images.into_iter().enumerate() {
        for seed in 0..4 {
            let mut random = Random::new(index as u64 * 100 + seed);
            let mut stick = with_sector(mkfs(kib, words), sector);
            stick.refuses_missing = seed % 2 == 0;
            with_stick(stick, move |files, driver, stick| async move {
                let mut model = Model::new();
                for round in 0..200 {
                    step(&files, &mut model, &mut random).await;
                    if random.below(30) == 0 {
                        files.world().sleep(random.below(2_000) as u64 * MS).await;
                    }
                    if round % 70 == 69 {
                        compare(&files, &stick, &model).await;
                        // It comes back, and everything is still there.
                        driver.pull(&stick);
                        files.wait_until_gone().await;
                        driver.offer(&stick).await;
                        files.find(&stick).await;
                    }
                }
                compare(&files, &stick, &model).await;
            });
        }
    }
}

/// The same on a stick that is nearly full, where every step can fail with `Full`. Then the old
/// state or a part of the new one is there, and everything else is as before.
#[test]
fn random_steps_without_room() {
    for seed in 0..12 {
        let mut random = Random::new(7_000 + seed);
        let stick = with_sector(mkfs(200, "-F 12 -s 1"), 512);
        with_stick(stick, move |files, _, stick| async move {
            let mut stored: BTreeMap<String, Vec<u8>> = BTreeMap::new();
            for _ in 0..80 {
                let name = format!("file number {}", random.below(12));
                let data = pattern(random.below(60_000), random.below(99));
                if random.below(4) == 0 {
                    let expected = stored.remove(&name).map(drop).ok_or(Error::NotFound);
                    assert_eq!(files.remove(&name, EntryKind::File).await, expected);
                    continue;
                }
                match files.copy(&name, &data).await {
                    Ok(()) => {
                        stored.insert(name, data);
                    }
                    Err(error) => {
                        assert_eq!(error, FULL);
                        // It has as much as there was room for, or does not exist.
                        match files.read_all(&name).await {
                            Ok(part) => {
                                assert!(data.starts_with(&part));
                                stored.insert(name, part);
                            }
                            Err(error) => {
                                assert_eq!(error, Error::NotFound);
                                assert_eq!(stored.remove(&name), None);
                            }
                        }
                    }
                }
            }
            let tree = check_later(&files, &stick).await;
            assert_eq!(tree.nodes.len(), stored.len());
            for (path, data) in &stored {
                assert!(tree.file(path) == Some(&data[..]), "{path}");
            }
            // An empty file needs no cluster.
            assert_eq!(files.open("file number 0", EMPTY).await.map(drop), Ok(()));
            assert_eq!(files.open("file number 0", NEW).await.unwrap().size, 0);
        });
    }
}
