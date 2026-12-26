//! The files of a stick, by the rules of the section "Names" on the page about `stick`.

use std::collections::BTreeMap;

use protocol::Error;
use protocol::files::{IS_A_FOLDER, NOT_A_FOLDER, NOT_EMPTY, TOO_FAR};

/// The most bytes that `write` fills with zeros.
const MOST_GAP: u64 = 1 << 20;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Node {
    /// The whole path, as it is written.
    pub path: String,
    /// The bytes of a file. A folder has none.
    pub bytes: Option<Vec<u8>>,
    pub time: u64,
}

/// All files and folders, by their paths in upper case.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Tree {
    pub nodes: BTreeMap<String, Node>,
    /// The time of the next change.
    pub time: u64,
}

/// Returns what is the same for all ways to write a path.
pub fn key(path: &str) -> String {
    path.chars().flat_map(char::to_uppercase).collect()
}

/// Splits a path into the folder and the last name. The top has neither.
fn split(path: &str) -> (&str, &str) {
    path.rsplit_once('/').unwrap_or(("", path))
}

/// Whether the first path is the second one, or lies in it.
pub fn lies_in(path: &str, folder: &str) -> bool {
    let (path, folder) = (key(path), key(folder));
    folder.is_empty() || path == folder || path.starts_with(&format!("{folder}/"))
}

/// Whether FAT allows this name.
fn is_allowed(name: &str) -> bool {
    let is_bad = |letter: char| letter < ' ' || "\"*/:<>?\\|\u{7f}".contains(letter);
    !name.contains(is_bad) && !name.ends_with(['.', ' '])
}

impl Tree {
    /// Adds a file.
    pub fn file(mut self, path: &str, bytes: &[u8]) -> Self {
        self.put(path, Some(bytes.to_vec()));
        self
    }

    /// Adds a folder.
    pub fn folder(mut self, path: &str) -> Self {
        self.put(path, None);
        self
    }

    fn put(&mut self, path: &str, bytes: Option<Vec<u8>>) {
        self.time += 2;
        let node = Node {
            path: path.to_owned(),
            bytes,
            time: self.time,
        };
        self.nodes.insert(key(path), node);
    }

    /// Looks at the folders on the way, from the top on.
    pub fn way(&self, path: &str) -> Result<(), Error> {
        for (place, _) in path.match_indices('/') {
            match self.nodes.get(&key(&path[..place])) {
                None => return Err(Error::NotFound),
                Some(node) if node.bytes.is_some() => return Err(NOT_A_FOLDER),
                Some(_) => {}
            }
        }
        Ok(())
    }

    pub fn find(&self, path: &str) -> Result<Node, Error> {
        if path.is_empty() {
            return Ok(Node {
                path: String::new(),
                bytes: None,
                time: 0,
            });
        }
        self.way(path)?;
        self.nodes.get(&key(path)).cloned().ok_or(Error::NotFound)
    }

    /// Returns the path of something new, with its folder as that is written.
    fn new_path(&self, path: &str) -> Result<String, Error> {
        let (folder, name) = split(path);
        if !is_allowed(name) {
            return Err(Error::NotAllowed);
        }
        let folder = self.find(folder)?.path;
        Ok(if folder.is_empty() {
            name.to_owned()
        } else {
            format!("{folder}/{name}")
        })
    }

    /// Returns everything directly in a folder, in the order of the bytes of the names.
    pub fn children(&self, folder: &str) -> Vec<(String, Node)> {
        let folder = key(folder);
        let nodes = self
            .nodes
            .iter()
            .filter(|(path, _)| split(path).0 == folder);
        let mut children: Vec<_> = nodes
            .map(|(_, node)| (split(&node.path).1.to_owned(), node.clone()))
            .collect();
        children.sort_by(|a, b| a.0.cmp(&b.0));
        children
    }

    pub fn make_folder(&mut self, path: &str) -> Result<(), Error> {
        match self.find(path) {
            Ok(_) => return Err(Error::AlreadyExists),
            Err(Error::NotFound) => self.way(path)?,
            Err(error) => return Err(error),
        }
        let path = self.new_path(path)?;
        self.put(&path, None);
        Ok(())
    }

    pub fn remove(&mut self, path: &str, is_folder: bool) -> Result<(), Error> {
        let node = self.find(path)?;
        match (&node.bytes, is_folder) {
            (Some(_), true) => return Err(NOT_A_FOLDER),
            (None, false) => return Err(IS_A_FOLDER),
            _ => {}
        }
        if !self.children(path).is_empty() {
            return Err(NOT_EMPTY);
        }
        self.nodes.remove(&key(path));
        Ok(())
    }

    pub fn rename(&mut self, old: &str, new: &str) -> Result<(), Error> {
        self.way(old)?;
        self.way(new)?;
        let node = self.find(old)?;
        let is_same = key(old) == key(new);
        if !is_same && node.bytes.is_none() && lies_in(new, old) {
            return Err(Error::InvalidArgument(protocol::Argument::Word2));
        }
        if !is_same && let Ok(other) = self.find(new) {
            match (&node.bytes, &other.bytes) {
                (Some(_), None) => return Err(IS_A_FOLDER),
                (None, Some(_)) => return Err(NOT_A_FOLDER),
                _ if !self.children(new).is_empty() => return Err(NOT_EMPTY),
                _ => {}
            }
        }
        let path = self.new_path(new)?;
        if !is_same {
            self.nodes.remove(&key(new));
        }
        let start = node.path.len();
        let moves: Vec<_> = self
            .nodes
            .keys()
            .filter(|path| lies_in(path, old))
            .cloned()
            .collect();
        for from in moves {
            let mut node = self.nodes.remove(&from).unwrap();
            node.path = format!("{path}{}", &node.path[start..]);
            self.nodes.insert(key(&node.path), node);
        }
        Ok(())
    }

    /// Carries out `open` with these bits.
    pub fn open(&mut self, path: &str, how: u64) -> Result<Node, Error> {
        match self.find(path) {
            Ok(node) if how & 32 != 0 && node.bytes.is_some() => Err(Error::AlreadyExists),
            Ok(node) => {
                if how & 16 != 0 && node.bytes.is_some() {
                    self.put(&node.path, Some(Vec::new()));
                }
                self.find(path)
            }
            Err(Error::NotFound) if how & 8 != 0 => {
                self.way(path)?;
                let path = self.new_path(path)?;
                self.put(&path, Some(Vec::new()));
                self.find(&path)
            }
            Err(error) => Err(error),
        }
    }

    pub fn read(&self, path: &str, position: u64, most: u64) -> Result<Vec<u8>, Error> {
        let bytes = self.find(path)?.bytes.ok_or(IS_A_FOLDER)?;
        let start = usize::try_from(position).unwrap().min(bytes.len());
        let end = (start + usize::try_from(most).unwrap()).min(bytes.len());
        Ok(bytes[start..end].to_vec())
    }

    /// Returns the new size. `None` as a position is the end.
    pub fn write(&mut self, path: &str, position: Option<u64>, new: &[u8]) -> Result<u64, Error> {
        let node = self.find(path)?;
        let mut bytes = node.bytes.ok_or(IS_A_FOLDER)?;
        let size = bytes.len() as u64;
        let position = position.unwrap_or(size);
        if position > size + MOST_GAP {
            return Err(TOO_FAR);
        }
        let start = usize::try_from(position).unwrap();
        bytes.resize(bytes.len().max(start + new.len()), 0);
        bytes[start..start + new.len()].copy_from_slice(new);
        let size = bytes.len() as u64;
        self.put(&node.path, Some(bytes));
        Ok(size)
    }
}
