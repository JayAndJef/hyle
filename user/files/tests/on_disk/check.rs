//! Looks at a disk without the server, and finds out whether everything fits together.
#![expect(clippy::unwrap_used, reason = "a test fails by panicking")]

use std::collections::{BTreeMap, BTreeSet};

use files::{CachedDisk, RedoxDisk};
use redoxfs::{BlockPtr, FileSystem, HEADER_RING, Node, TreeList, TreePtr};
use syscall::error::{EIO, Error, Result};

use crate::paper::Paper;
use crate::redox_disk::ServerDisk;

/// Opens the file system of a disk with the library alone.
pub fn open(disk: &Paper) -> FileSystem<ServerDisk<Paper>> {
    let disk = ServerDisk::new(CachedDisk::new(disk.clone(), 64).unwrap());
    FileSystem::open(disk, None, None, false).unwrap()
}

/// Reads something with the library alone, without changing anything.
pub fn look<T>(
    fs: &mut FileSystem<ServerDisk<Paper>>,
    read: impl FnOnce(&mut redoxfs::Transaction<'_, ServerDisk<Paper>>) -> Result<T>,
) -> T {
    let mut result = None;
    let _ = fs.tx(|step| {
        result = Some(read(step));
        Err::<(), _>(Error::new(EIO))
    });
    result.unwrap().unwrap()
}

/// Checks that each block is either free or belongs to exactly one thing, as far as the numbers
/// say it, and that every checksum is right. Returns how many files have no name.
pub fn check(disk: &Paper) -> usize {
    let mut fs = open(&disk.copy());
    let blocks = fs.header.size() / redoxfs::BLOCK_SIZE;
    let free = fs.allocator().free();
    let (used, nameless) = look(&mut fs, |step| {
        // The headers, and one block that is never used.
        let mut used = HEADER_RING + 1;

        // The list of changes to the free blocks.
        let mut next = step.header.alloc;
        while !next.is_null() {
            let list = step.read_block(next)?;
            next = list.data().prev;
            used += 1;
        }

        // The list of files without a name.
        let mut nameless = BTreeSet::new();
        let mut next = step.header.release;
        let mut lists = 0;
        while !next.is_null() {
            let list = step.read_block(next)?;
            next = list.data().prev;
            lists += 1;
            let entries = list.data().entries;
            nameless.extend(entries.iter().map(TreePtr::id).filter(|id| *id != 0));
        }
        assert!(lists <= 1, "the list of removed files has {lists} blocks");
        used += lists;

        // The tables that lead from a number to a file.
        let mut in_tables = BTreeSet::new();
        used += 1;
        let third = step.read_block(step.header.tree)?;
        for (i3, second) in third.data().ptrs.iter().enumerate() {
            let second: BlockPtr<TreeList<_>> = *second;
            if second.is_null() {
                continue;
            }
            used += 1;
            let second = step.read_block(second)?;
            for (i2, first) in second.data().ptrs.iter().enumerate() {
                if first.is_null() {
                    continue;
                }
                used += 1;
                let first = step.read_block(*first)?;
                for (i1, lowest) in first.data().ptrs.iter().enumerate() {
                    if lowest.is_null() {
                        continue;
                    }
                    used += 1;
                    let lowest = step.read_block(*lowest)?;
                    for (i0, node) in lowest.data().ptrs.iter().enumerate() {
                        if !node.is_null() {
                            in_tables.insert(TreePtr::<Node>::from_indexes((i3, i2, i1, i0)).id());
                        }
                    }
                }
            }
        }

        // Everything that has a name, from the top on. Each has as many names as it says.
        let mut names: BTreeMap<u32, u32> = BTreeMap::from([(1, 1)]);
        let mut folders = vec![TreePtr::<Node>::root()];
        while let Some(folder) = folders.pop() {
            let mut entries = Vec::new();
            step.child_nodes(folder, &mut entries)?;
            for entry in entries {
                let id = entry.node_ptr().id();
                *names.entry(id).or_insert(0) += 1;
                if names[&id] == 1 && step.read_tree(entry.node_ptr())?.data().is_dir() {
                    folders.push(entry.node_ptr());
                }
            }
        }
        for (id, count) in &names {
            let node = step.read_tree(TreePtr::<Node>::new(*id))?;
            assert_eq!(node.data().links(), *count, "names of {id}");
            assert!(!nameless.contains(id));
        }
        let mut known: BTreeSet<u32> = names.into_keys().collect();
        known.extend(&nameless);
        assert_eq!(known, in_tables, "things that nothing leads to");

        // All bytes of all files.
        for id in &known {
            let node = step.read_tree(TreePtr::<Node>::new(*id))?;
            used += node.data().blocks();
            if node.data().is_file() {
                let mut position = 0;
                let mut bytes = vec![0; 1 << 17];
                while position < node.data().size() {
                    let count = step.read_node_inner(&node, position, &mut bytes)?;
                    assert!(count > 0);
                    position += count as u64;
                }
            }
        }
        Ok((used, nameless.len()))
    });
    assert_eq!(
        used + free,
        blocks,
        "{used} blocks are used, and {free} free"
    );
    nameless
}
