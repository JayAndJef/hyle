//! Random lines in a tree with links, compared with a simple model of the pages
//! `docs/spec/tools.md` and `docs/spec/files.md`. After each line, everything from `/` on must be
//! as the model says, and so must the result and the output.
//!
//! The model knows no requests. It follows a path from name to name, and changes its tree.
//!
//! **What it leaves out:** where the pages do not say what happens, or where the tools do something
//! else than the page and `links.rs` has a test for it. Then the model returns [`Open`], and nobody
//! runs the line. Each place says why.

use std::collections::BTreeMap;

use proptest::prelude::*;
use proptest::sample::{Index, select};
use protocol::files::MAX_LINKS;

use crate::world::World;

/// The number of something in [`Model::nodes`].
type Number = usize;

#[derive(Clone, Debug, PartialEq, Eq)]
enum Node {
    File(String),
    Folder {
        above: Number,
        entries: BTreeMap<String, Number>,
    },
    Link(String),
}

/// Why a path leads to nothing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Lost {
    /// Something is missing, or a file is where a folder should be.
    Missing,
    /// The path leads through more than 40 links.
    TooManyLinks,
    /// It ends with a link and `/`, and the link itself was asked for.
    LinkWithSlash,
}

/// Where a path leads.
#[derive(Clone, Debug)]
struct Place {
    /// The folder, and the name in it. `None` for a path such as `a/..`.
    name: Option<(Number, String)>,
    /// What is there now.
    node: Option<Number>,
    /// Whether the path ends with `/`.
    has_slash: bool,
}

/// The pages do not say what this line does.
#[derive(Debug)]
struct Open;

/// The result of a line, and what it prints.
type Outcome = Result<(bool, String), Open>;

#[derive(Clone, Debug)]
struct Model {
    /// Removed things stay in here, but no folder has them.
    nodes: Vec<Node>,
}

const TOP: Number = 0;

/// Returns the last name in a path, as the tools see it.
fn last_name(path: &str) -> Option<&str> {
    path.split('/').rfind(|name| !name.is_empty())
}

fn is_only_a_place(path: &str) -> bool {
    matches!(last_name(path), None | Some("." | ".."))
}

impl Model {
    fn new() -> Self {
        let mut model = Self {
            nodes: vec![Node::Folder {
                above: TOP,
                entries: BTreeMap::new(),
            }],
        };
        for name in ["bin", "home", "tmp"] {
            model.add_folder(TOP, name);
        }
        model
    }

    // The tree

    fn entries(&self, folder: Number) -> &BTreeMap<String, Number> {
        match &self.nodes[folder] {
            Node::Folder { entries, .. } => entries,
            other => panic!("{other:?} is no folder"),
        }
    }

    fn is_folder(&self, node: Number) -> bool {
        matches!(self.nodes[node], Node::Folder { .. })
    }

    /// Returns whether this is `/`, or one of the folders in it that always stay.
    fn is_fixed(&self, node: Number) -> bool {
        let mut fixed = ["bin", "home", "tmp"].map(|name| self.entries(TOP).get(name));
        node == TOP || fixed.iter_mut().any(|one| *one == Some(&node))
    }

    fn is_link(&self, node: Number) -> bool {
        matches!(self.nodes[node], Node::Link(_))
    }

    /// Puts something into a folder, in place of what has this name there.
    fn put(&mut self, folder: Number, name: &str, node: Number) {
        if let Node::Folder { above, .. } = &mut self.nodes[node] {
            *above = folder;
        }
        match &mut self.nodes[folder] {
            Node::Folder { entries, .. } => entries.insert(name.into(), node),
            other => panic!("{other:?} is no folder"),
        };
    }

    fn take(&mut self, folder: Number, name: &str) {
        match &mut self.nodes[folder] {
            Node::Folder { entries, .. } => entries.remove(name).unwrap(),
            other => panic!("{other:?} is no folder"),
        };
    }

    fn add(&mut self, folder: Number, name: &str, node: Node) -> Number {
        self.nodes.push(node);
        let number = self.nodes.len() - 1;
        self.put(folder, name, number);
        number
    }

    fn add_folder(&mut self, folder: Number, name: &str) -> Number {
        let node = Node::Folder {
            above: folder,
            entries: BTreeMap::new(),
        };
        self.add(folder, name, node)
    }

    /// Returns the folder and all those above it.
    fn way_up(&self, mut folder: Number) -> Vec<Number> {
        let mut way = vec![folder];
        while folder != TOP {
            folder = match &self.nodes[folder] {
                Node::Folder { above, .. } => *above,
                other => panic!("{other:?} is no folder"),
            };
            way.push(folder);
        }
        way
    }

    /// Adds everything in a folder in the form of `World::tree`.
    fn show(&self, folder: Number, before: &str, shown: &mut Vec<(String, String)>) {
        for (name, node) in self.entries(folder) {
            let path = format!("{before}{name}");
            match &self.nodes[*node] {
                Node::File(contents) => shown.push((path, contents.clone())),
                Node::Link(target) => shown.push((format!("{path}@"), target.clone())),
                Node::Folder { .. } => {
                    let path = format!("{path}/");
                    self.show(*node, &path, shown);
                    shown.push((path, String::new()));
                }
            }
        }
    }

    fn tree(&self) -> Vec<(String, String)> {
        let mut shown = Vec::new();
        self.show(TOP, "", &mut shown);
        shown.sort();
        shown
    }

    // Paths

    /// Follows a path from `/home` on. `follows` says whether it also follows a link at the end.
    /// The last name need not exist.
    fn find(&self, path: &str, follows: bool) -> Result<Place, Lost> {
        self.find_from(self.entries(TOP)["home"], path, follows)
    }

    /// Does the same from another folder on.
    fn find_from(&self, start: Number, path: &str, follows: bool) -> Result<Place, Lost> {
        // The names that are still to come, the next one last.
        let split = |path: &str| -> Vec<String> {
            let names = path.split('/').filter(|name| !name.is_empty());
            names.rev().map(String::from).collect()
        };
        let mut folder = if path.starts_with('/') { TOP } else { start };
        let mut rest = split(path);
        let has_slash = path.ends_with('/');
        // Also set by a target that ends with `/`.
        let mut needs_folder = has_slash;
        let mut links = 0;
        while let Some(name) = rest.pop() {
            let is_last = rest.is_empty();
            if name == "." || name == ".." {
                if name == ".." {
                    folder = self.way_up(folder).get(1).copied().unwrap_or(TOP);
                }
                continue;
            }
            let node = self.entries(folder).get(&name).copied();
            let place = Place {
                name: Some((folder, name)),
                node,
                has_slash: needs_folder,
            };
            let Some(node) = node else {
                return if is_last {
                    Ok(place)
                } else {
                    Err(Lost::Missing)
                };
            };
            match &self.nodes[node] {
                Node::Folder { .. } if is_last => return Ok(place),
                Node::Folder { .. } => folder = node,
                Node::File(_) if is_last && !needs_folder => return Ok(place),
                Node::File(_) => return Err(Lost::Missing),
                Node::Link(_) if is_last && !follows && needs_folder => {
                    return Err(Lost::LinkWithSlash);
                }
                Node::Link(_) if is_last && !follows => return Ok(place),
                Node::Link(target) => {
                    links += 1;
                    if links > MAX_LINKS {
                        return Err(Lost::TooManyLinks);
                    }
                    if target.starts_with('/') {
                        folder = TOP;
                    }
                    needs_folder |= is_last && target.ends_with('/');
                    rest.extend(split(target));
                }
            }
        }
        // It ends with `.` or `..`, or is only `/`.
        Ok(Place {
            name: None,
            node: Some(folder),
            has_slash: true,
        })
    }

    /// Returns what a path leads to.
    fn get(&self, path: &str, follows: bool) -> Result<Number, Lost> {
        self.find(path, follows)?.node.ok_or(Lost::Missing)
    }

    /// Returns what is in a file.
    fn read(&self, path: &str) -> Option<&str> {
        match &self.nodes[self.get(path, true).ok()?] {
            Node::File(contents) => Some(contents),
            _ => None,
        }
    }

    // What changes the tree without a tool

    fn write(&mut self, path: &str, contents: &str) -> bool {
        let Ok(place) = self.find(path, true) else {
            return false;
        };
        let contents = Node::File(contents.into());
        match (place.node, place.name) {
            (Some(node), _) if self.is_folder(node) => return false,
            (Some(node), _) => self.nodes[node] = contents,
            (None, Some(_)) if place.has_slash => return false,
            (None, Some((folder, name))) => drop(self.add(folder, &name, contents)),
            (None, None) => return false,
        }
        true
    }

    fn link(&mut self, path: &str, target: &str) -> bool {
        match self.find(path, false) {
            Ok(Place {
                name: Some((folder, name)),
                node: None,
                has_slash: false,
            }) => {
                self.add(folder, &name, Node::Link(target.into()));
                true
            }
            _ => false,
        }
    }

    // The tools

    fn rm(&mut self, line: &Line) -> Outcome {
        let is_quiet = line.has('f');
        let mut is_done = is_quiet || !line.paths.is_empty();
        for path in &line.paths {
            if line.has('r') && is_only_a_place(path) {
                is_done = false;
                continue;
            }
            let place = match self.find(path, false) {
                Ok(place) => place,
                // The page refuses a link to a folder. Any other one with `/` leads to nothing.
                Err(Lost::LinkWithSlash) => {
                    let behind = self.get(path, true);
                    is_done &= is_quiet && !behind.is_ok_and(|node| self.is_folder(node));
                    continue;
                }
                Err(Lost::Missing) => {
                    is_done &= is_quiet;
                    continue;
                }
                Err(_) => {
                    is_done = false;
                    continue;
                }
            };
            match (place.node, place.name) {
                (None, _) => is_done &= is_quiet,
                (Some(node), Some((folder, name))) => {
                    if self.is_folder(node) && !line.has('r') {
                        is_done = false;
                    } else if self.is_fixed(node) {
                        // What is in it goes, and then the folder has to stay.
                        if let Node::Folder { entries, .. } = &mut self.nodes[node] {
                            entries.clear();
                        }
                        is_done = false;
                    } else {
                        self.take(folder, &name);
                    }
                }
                // Without `-r`, a folder.
                (Some(_), None) => is_done = false,
            }
        }
        Ok((is_done, String::new()))
    }

    fn mkdir(&mut self, line: &Line) -> Outcome {
        let mut is_done = true;
        for path in &line.paths {
            is_done &= if line.has('p') {
                self.make_all(path)
            } else {
                self.make_folder(path)
            };
        }
        Ok((is_done, String::new()))
    }

    fn make_folder(&mut self, path: &str) -> bool {
        match self.find(path, false) {
            Ok(Place {
                name: Some((folder, name)),
                node: None,
                ..
            }) => {
                self.add_folder(folder, &name);
                true
            }
            _ => false,
        }
    }

    /// Makes the folders on the way too.
    fn make_all(&mut self, path: &str) -> bool {
        let ends = path.match_indices('/').map(|(end, _)| end);
        let ends: Vec<_> = ends.chain([path.len()]).filter(|end| *end > 0).collect();
        ends.into_iter().all(|end| {
            let part = &path[..end];
            let there = self.get(part, true);
            there.is_ok_and(|node| self.is_folder(node)) || self.make_folder(part)
        })
    }

    /// Splits the paths of `cp` and `mv` into sources and target. Returns whether the target is a
    /// folder, or `None` if the tool does nothing.
    fn target<'l>(&self, line: &'l Line) -> Option<(&'l [String], &'l str, bool)> {
        let (target, sources) = line.paths.split_last()?;
        let is_folder = match self.find(target, true) {
            Ok(place) => place.node.is_some_and(|node| self.is_folder(node)),
            Err(Lost::Missing) => false,
            Err(_) => return None,
        };
        let can_be = is_folder || sources.len() == 1;
        (can_be && !sources.is_empty()).then_some((sources, target, is_folder))
    }

    /// Returns the path that a source gets.
    fn place_for(source: &str, target: &str, is_folder: bool) -> String {
        match last_name(source) {
            Some(name) if is_folder && name != ".." => format!("{target}/{name}"),
            _ => target.into(),
        }
    }

    fn cp(&mut self, line: &Line) -> Outcome {
        let Some((sources, target, is_folder)) = self.target(line) else {
            return Ok((false, String::new()));
        };
        // The folder is found only once, also if a copy replaces a link on the way to it.
        let into = is_folder.then(|| self.get(target, true).unwrap());
        let mut is_done = true;
        // What was copied, and the files that came out.
        let (mut seen, mut made) = (Vec::new(), Vec::new());
        for source in sources {
            let Ok(from) = self.get(source, true) else {
                is_done = false;
                continue;
            };
            if self.is_folder(from) && !line.has('r') {
                is_done = false;
                continue;
            }
            if seen.contains(&(from, last_name(source))) {
                continue;
            }
            seen.push((from, last_name(source)));
            let name = last_name(source).filter(|_| !is_only_a_place(source));
            is_done &= match (into, name) {
                (Some(folder), Some(name)) => {
                    self.copy_into(folder, name, from, line, &mut made)?
                }
                // The contents go into the folder itself.
                (Some(folder), None) => self.copy_all_into(from, folder)?,
                (None, _) => self.copy_as(from, target)?,
            };
        }
        Ok((is_done, String::new()))
    }

    /// Copies something to a path that no folder has. A link there is named, so a file goes to
    /// where it leads. Returns whether all of it has worked.
    fn copy_as(&mut self, from: Number, to: &str) -> Result<bool, Open> {
        if let Node::File(contents) = self.nodes[from].clone() {
            let is_same = self.get(to, true) == Ok(from);
            return Ok(!is_same && self.write(to, &contents));
        }
        // No folder takes the place of a link.
        match self.find(to, false) {
            Ok(Place {
                name: Some((above, name)),
                node: None,
                ..
            }) if !self.way_up(above).contains(&from) => {
                let folder = self.add_folder(above, &name);
                self.copy_all_into(from, folder)
            }
            _ => Ok(false),
        }
    }

    /// Copies something into a folder under this name. `made` has the files that `cp` has made
    /// for other sources.
    fn copy_into(
        &mut self,
        folder: Number,
        name: &str,
        from: Number,
        line: &Line,
        made: &mut Vec<Number>,
    ) -> Result<bool, Open> {
        let there = self.entries(folder).get(name).copied();
        if self.is_folder(from) {
            return match there {
                Some(there) if self.is_folder(there) => self.copy_all_into(from, there),
                Some(_) => Ok(false),
                None if self.way_up(folder).contains(&from) => Ok(false),
                None => {
                    let copy = self.add_folder(folder, name);
                    self.copy_all_into(from, copy)
                }
            };
        }
        let there = match there {
            // It leaves such a link.
            Some(there) if self.is_link(there) && line.has('r') => return Ok(false),
            // Without `-r`, the page is silent. This is what Linux does.
            Some(there) if self.is_link(there) => {
                let Ok(place) = self.find_from(folder, name, true) else {
                    return Ok(false);
                };
                if place.node.is_none() {
                    let Some((folder, name)) = place.name.filter(|_| !place.has_slash) else {
                        return Ok(false);
                    };
                    let copy = self.nodes[from].clone();
                    made.push(self.add(folder, &name, copy));
                    return Ok(true);
                }
                place.node
            }
            there => there,
        };
        let copy = self.nodes[from].clone();
        match there {
            Some(there) if there == from || self.is_folder(there) || made.contains(&there) => {
                return Ok(false);
            }
            Some(there) => {
                self.nodes[there] = copy;
                made.push(there);
            }
            None => made.push(self.add(folder, name, copy)),
        }
        Ok(true)
    }

    /// Copies all that is in one folder into another one, which is not the same and does not lie in
    /// it.
    fn copy_all_into(&mut self, from: Number, to: Number) -> Result<bool, Open> {
        if self.way_up(to).contains(&from) {
            return Ok(false);
        }
        let mut before = Vec::new();
        self.show(from, "", &mut before);
        let is_done = self.copy_all(from, to);
        let mut after = Vec::new();
        self.show(from, "", &mut after);
        // The target holds the source, and the copy has replaced something in there on its way.
        // What comes out depends on the order.
        if before == after {
            Ok(is_done)
        } else {
            Err(Open)
        }
    }

    /// Does the work for that. Nothing goes through a link that is there.
    fn copy_all(&mut self, from: Number, to: Number) -> bool {
        let mut is_done = true;
        for (name, node) in self.entries(from).clone() {
            let there = self.entries(to).get(&name).copied();
            match (self.nodes[node].clone(), there) {
                (Node::Folder { .. }, None) => {
                    let folder = self.add_folder(to, &name);
                    is_done &= self.copy_all(node, folder);
                }
                (Node::Folder { .. }, Some(there)) if self.is_folder(there) => {
                    is_done &= self.copy_all(node, there);
                }
                (Node::Folder { .. }, Some(_)) => is_done = false,
                (_, Some(there)) if self.is_folder(there) => is_done = false,
                (Node::File(_), Some(there)) if self.is_link(there) => is_done = false,
                (file @ Node::File(_), Some(there)) => self.nodes[there] = file,
                (other, _) => drop(self.add(to, &name, other)),
            }
        }
        is_done
    }

    fn mv(&mut self, line: &Line) -> Outcome {
        // The target is a link in a circle, or one through a file. On Linux, `mv` replaces it, and
        // here not. The page does not say which is right.
        let last = line.paths.last().unwrap();
        let is_link = self.get(last, false).is_ok_and(|node| self.is_link(node));
        if is_link && self.find(last, true).is_err() {
            return Err(Open);
        }
        let Some((sources, target, is_folder)) = self.target(line) else {
            return Ok((false, String::new()));
        };
        let mut is_done = true;
        let mut moved = Vec::new();
        for source in sources {
            let to = Self::place_for(source, target, is_folder);
            match self.move_to(source, &to, &moved)? {
                Some(node) => moved.push(node),
                None => is_done = false,
            }
        }
        Ok((is_done, String::new()))
    }

    /// Moves one thing, and returns its number. `None` is an error.
    fn move_to(
        &mut self,
        source: &str,
        to: &str,
        moved: &[Number],
    ) -> Result<Option<Number>, Open> {
        let from = self.find(source, false);
        let Ok(Place {
            name: Some((old_folder, old_name)),
            node: Some(node),
            ..
        }) = from
        else {
            return Ok(None);
        };
        if is_only_a_place(source) || self.is_fixed(node) {
            return Ok(None);
        }
        let Ok(Place {
            name: Some((folder, name)),
            node: there,
            has_slash,
        }) = self.find(to, false)
        else {
            return Ok(None);
        };
        // Between `/tmp` and the rest, only links can move.
        let tmp = self.entries(TOP)["tmp"];
        let [is_in_tmp, was_in_tmp] =
            [folder, old_folder].map(|folder| self.way_up(folder).contains(&tmp));
        let is_other_place = is_in_tmp != was_in_tmp;
        // Only the link to it would be left. The page does not say it, but Linux does the same.
        let is_target = self.is_link(node) && self.get(source, true).ok() == there;
        let is_possible = match (self.is_folder(node), there) {
            (true, _) if is_other_place || self.way_up(folder).contains(&node) => false,
            // The page allows it for `/home`, and says nothing about the others.
            (true, Some(there)) if there != node && self.is_fixed(there) => return Err(Open),
            (true, Some(there)) => {
                there != node && self.is_folder(there) && self.entries(there).is_empty()
            }
            (true, None) => true,
            (false, _) if has_slash || is_other_place && !self.is_link(node) => false,
            (false, Some(there)) => {
                !(there == node || self.is_folder(there) || is_target || moved.contains(&there))
            }
            (false, None) => true,
        };
        if !is_possible {
            return Ok(None);
        }
        self.take(old_folder, &old_name);
        self.put(folder, &name, node);
        Ok(Some(node))
    }

    // The tools that only read

    fn cat(&self, line: &Line) -> Outcome {
        let mut out = String::new();
        let mut is_done = true;
        for path in &line.paths {
            match self.read(path) {
                Some(contents) => out += contents,
                None => is_done = false,
            }
        }
        Ok((is_done, out))
    }

    fn ls(&self, line: &Line) -> Outcome {
        let [path] = &line.paths[..] else {
            return Err(Open);
        };
        let itself = self.get(path, false);
        let shown = match self.get(path, true) {
            Ok(node) => Some(node),
            // A link that leads to nothing is shown itself. It must be the last part of the path.
            Err(_) => itself.ok().filter(|node| self.is_link(*node)),
        };
        let Some(node) = shown else {
            return Ok((false, String::new()));
        };
        if !self.is_folder(node) || line.has('l') && itself.is_ok_and(|node| self.is_link(node)) {
            let target = match itself.map(|node| &self.nodes[node]) {
                Ok(Node::Link(target)) if line.has('l') => format!(" -> {target}"),
                _ => String::new(),
            };
            return Ok((true, format!("{path}{target}\n")));
        }
        let mut out = String::new();
        for (name, node) in self.entries(node) {
            out += name;
            match &self.nodes[*node] {
                Node::Link(target) if line.has('l') => out += &format!(" -> {target}"),
                _ => {}
            }
            out.push('\n');
        }
        Ok((true, out))
    }

    fn search(&self, line: &Line) -> Outcome {
        let mut out = String::new();
        let mut is_done = true;
        for path in &line.paths {
            match self.get(path, false) {
                Ok(node) => self.walk(node, path, line.options, &mut out),
                // The link leads to a folder, and the `/` says that this one is meant.
                Err(Lost::LinkWithSlash) => match self.get(path, true) {
                    Ok(node) => self.walk(node, path, line.options, &mut out),
                    Err(_) => is_done = false,
                },
                Err(_) => is_done = false,
            }
        }
        Ok((is_done, out))
    }

    /// Adds the rows of `find` for something with all that is in it.
    fn walk(&self, node: Number, path: &str, kind: &str, out: &mut String) {
        let is_wanted = match kind {
            "f" => matches!(self.nodes[node], Node::File(_)),
            "d" => self.is_folder(node),
            _ => true,
        };
        if is_wanted {
            *out += &format!("{path}\n");
        }
        if self.is_folder(node) {
            for (name, inner) in self.entries(node) {
                let between = if path.ends_with('/') { "" } else { "/" };
                self.walk(*inner, &format!("{path}{between}{name}"), kind, out);
            }
        }
    }

    /// `grep -r` for a letter that is in every file.
    fn grep(&self, line: &Line) -> Outcome {
        let mut rows = Vec::new();
        let mut is_done = true;
        let mut has_folder = line.paths.len() > 1;
        for path in &line.paths {
            let Ok(node) = self.get(path, true) else {
                is_done = false;
                continue;
            };
            if self.is_folder(node) {
                has_folder = true;
                let mut files = String::new();
                self.walk(node, path, "f", &mut files);
                rows.extend(files.lines().map(String::from));
            } else {
                rows.push(path.clone());
            }
        }
        let mut out = String::new();
        for path in rows {
            let contents = self.read(&path).unwrap();
            if has_folder {
                out += &format!("{path}:");
            }
            out += &format!("{contents}\n");
        }
        // Without any file, the result is 1, and there is no message.
        if is_done && out.is_empty() {
            Err(Open)
        } else {
            Ok((is_done, out))
        }
    }

    fn run(&mut self, line: &Line) -> Outcome {
        match line.tool {
            "rm" => self.rm(line),
            "mkdir" => self.mkdir(line),
            "cp" => self.cp(line),
            "mv" => self.mv(line),
            "cat" => self.cat(line),
            "ls" => self.ls(line),
            "find" => self.search(line),
            "grep" => self.grep(line),
            other => panic!("the model does not know {other}"),
        }
    }
}

/// How to get a path when its turn comes.
#[derive(Clone, Debug)]
enum Way {
    Text(String),
    /// Something that is there, so that not nearly all lines are about nothing.
    There {
        which: Index,
        /// Whether it is written from the top on.
        from_top: bool,
        /// What follows.
        end: &'static str,
    },
}

impl Way {
    /// Returns the path. For the target of a link in `folder`, it is written from there on.
    fn path(&self, model: &Model, folder: &str) -> String {
        match self {
            Self::Text(path) => path.clone(),
            Self::There {
                which,
                from_top,
                end,
            } => {
                let mut there = model.tree();
                there.retain(|(path, _)| path.starts_with("home/") || path.starts_with("tmp/"));
                let path = which.get(&there).0.trim_end_matches(['/', '@']);
                let inside = path.strip_prefix("home/").filter(|path| !path.is_empty());
                match inside {
                    Some(path) if !from_top => {
                        let up = "../".repeat(folder.split('/').count() - 1);
                        format!("{up}{path}{end}")
                    }
                    _ => format!("/{path}{end}"),
                }
            }
        }
    }
}

/// A command.
#[derive(Clone, Debug)]
struct Line {
    tool: &'static str,
    /// The letters. For `find`, the kind.
    options: &'static str,
    paths: Vec<String>,
}

impl Line {
    fn has(&self, option: char) -> bool {
        self.options.contains(option)
    }

    /// Returns the words that somebody would type.
    fn words(&self) -> Vec<String> {
        let mut words = vec![String::from(self.tool)];
        let paths = self.paths.iter().cloned();
        match (self.tool, self.options) {
            ("find", "") => words.extend(paths),
            ("find", kind) => {
                words.extend(paths);
                words.extend(["-type".into(), kind.into()]);
            }
            ("grep", _) => {
                words.extend(["-r".into(), "t".into()]);
                words.extend(paths);
            }
            (_, "") => words.extend(paths),
            (_, options) => {
                words.push(format!("-{options}"));
                words.extend(paths);
            }
        }
        words
    }
}

/// What happens next.
#[derive(Clone, Debug)]
enum Step {
    Write(Way),
    Link(Way, Way),
    Run {
        tool: &'static str,
        options: &'static str,
        paths: Vec<Way>,
    },
}

/// Few names, so that they meet often.
const NAMES: [&str; 4] = ["a", "b", "c", "d"];

fn way() -> impl Strategy<Value = Way> {
    let ends = prop_oneof![
        3 => Just(""),
        1 => select(vec!["/", "/.", "/..", "/a", "/b", "/../c", "/../d/a"]),
    ];
    let there = (any::<Index>(), prop::bool::weighted(0.1), ends);
    let there = there.prop_map(|(which, from_top, end)| Way::There {
        which,
        from_top,
        end,
    });
    prop_oneof![1 => text().prop_map(Way::Text), 6 => there]
}

fn text() -> impl Strategy<Value = String> {
    let name = prop_oneof![
        12 => select(&NAMES[..]),
        1 => Just("."),
        2 => Just(".."),
    ];
    let names = prop::collection::vec(name, 1..4);
    let start = prop_oneof![8 => Just(""), 2 => Just("/home/"), 1 => Just("/tmp/")];
    let end = prop_oneof![7 => Just(""), 1 => Just("/")];
    (start, names, end).prop_map(|(start, names, end)| format!("{start}{}{end}", names.join("/")))
}

fn step() -> impl Strategy<Value = Step> {
    let tool = select(vec![
        ("rm", ""),
        ("rm", "r"),
        ("rm", "rf"),
        ("rm", "f"),
        ("cp", ""),
        ("cp", "r"),
        ("cp", "r"),
        ("cp", "r"),
        ("cp", "r"),
        ("mv", ""),
        ("mv", ""),
        ("mv", ""),
        ("mv", ""),
        ("mkdir", ""),
        ("mkdir", "p"),
        ("cat", ""),
        ("ls", ""),
        ("ls", "l"),
        ("find", ""),
        ("find", "f"),
        ("find", "d"),
        ("grep", "r"),
    ]);
    // `cp` and `mv` need at least two.
    let paths = prop_oneof![
        5 => prop::collection::vec(way(), 2),
        1 => prop::collection::vec(way(), 3..5),
    ];
    let run = (tool, paths).prop_map(|((tool, options), mut paths)| {
        match tool {
            "ls" => paths.truncate(1),
            // Otherwise there is soon nothing left.
            "rm" => paths.truncate(paths.len() - 1),
            _ => {}
        }
        Step::Run {
            tool,
            options,
            paths,
        }
    });
    prop_oneof![
        2 => way().prop_map(Step::Write),
        4 => (way(), way()).prop_map(|(path, target)| Step::Link(path, target)),
        8 => run,
    ]
}

/// What is there at the start.
const START: [&str; 9] = [
    "/home/a/a",
    "/home/a/b/a",
    "/home/a/b/c/d",
    "/home/b/a",
    "/home/b/b/b",
    "/home/c",
    "/home/d/",
    "/tmp/a/b",
    "/tmp/c",
];

/// Runs the steps with both.
fn compare(steps: &[Step]) {
    let world = World::new();
    let mut model = Model::new();
    for path in START {
        world.add(path);
        assert!(model.make_all(path.rsplit_once('/').unwrap().0));
        if !path.ends_with('/') {
            let contents = format!("text of {path}");
            world.write(path, contents.as_bytes());
            assert!(model.write(path, &contents));
        }
    }
    for (number, step) in steps.iter().enumerate() {
        match step {
            Step::Write(way) => {
                let path = &way.path(&model, "");
                let contents = format!("text {number}");
                if model.write(path, &contents) {
                    world.write(path, contents.as_bytes());
                }
            }
            Step::Link(path, target) => {
                let path = &path.path(&model, "");
                let target = &target.path(&model, path);
                let path_from_top = if path.starts_with('/') {
                    path.clone()
                } else {
                    format!("/home/{path}")
                };
                let is_made = world.files().make_link(target, &path_from_top).is_ok();
                assert_eq!(is_made, model.link(path, target), "{path} -> {target}");
            }
            Step::Run {
                tool,
                options,
                paths,
            } => {
                let line = &Line {
                    tool,
                    options,
                    paths: paths.iter().map(|way| way.path(&model, "")).collect(),
                };
                let mut after = model.clone();
                let words = line.words();
                let words: Vec<&str> = words.iter().map(String::as_str).collect();
                let Ok((is_done, out)) = after.run(line) else {
                    continue;
                };
                let before = std::mem::replace(&mut model, after).tree();
                let ran = world.run_words(&words);
                let context = || format!("{words:?} in {before:?}: {ran:?}");
                assert_eq!(world.tree("/"), model.tree(), "{}", context());
                assert_eq!(ran.result == 0, is_done, "{}", context());
                // This is only a hint, and no error.
                let mut errors = ran.errors.lines();
                let is_silent = errors.all(|row| row.ends_with(" is named more than once"));
                assert_eq!(is_silent, is_done, "{}", context());
                if line.tool == "ls" && line.has('l') {
                    // Kind, size and time come first.
                    let rows = ran.out.lines().map(|row| {
                        let words: Vec<_> = row.split_whitespace().collect();
                        words[4..].join(" ") + "\n"
                    });
                    assert_eq!(rows.collect::<String>(), out, "{}", context());
                } else {
                    assert_eq!(ran.out, out, "{}", context());
                }
            }
        }
        assert_eq!(world.tree("/"), model.tree(), "{step:?}");
    }
    world.give_memory_back();
}

/// Says how many cases there are.
fn cases() -> u32 {
    let wanted = std::env::var("PROPTEST_CASES").ok();
    wanted.map_or(400, |count| count.parse().unwrap())
}

proptest! {
    #![proptest_config(ProptestConfig {
        cases: cases(),
        failure_persistence: None,
        max_shrink_iters: 20_000,
        ..ProptestConfig::default()
    })]

    #[test]
    fn the_tree_is_always_as_the_model_says(steps in prop::collection::vec(step(), 1..40)) {
        compare(&steps);
    }
}
