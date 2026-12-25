//! What the server needs from the part that keeps the tree and the bytes.

use core::num::NonZeroU64;

use protocol::Error;
use protocol::files::EntryKind;

/// The number of a file or folder. Nothing else has the same one as long as it exists, and that
/// is also as long as somebody [holds](Store::hold) it.
pub type Number = NonZeroU64;

/// What a [`Store`] knows about a file or folder, apart from its contents.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Node {
    /// Its number.
    pub number: Number,
    /// Whether it is a file or a folder.
    pub kind: EntryKind,
    /// How many bytes a file has. 0 for a folder.
    pub size: u64,
    /// When it was last changed, in seconds since 1970.
    pub time: u64,
}

/// How much room a [`Store`] has, in Pages.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Space {
    /// All of it.
    pub pages: u64,
    /// What is free. Never more than `pages`.
    pub free: u64,
}

/// Keeps files and folders. It knows numbers and names, but no paths, programs or rights.
///
/// There are three: [`Ram`](crate::ram::Ram), [`DiskFiles`](crate::redox::DiskFiles), and
/// [`Joined`](crate::joined::Joined), which makes one tree of the other two. The functions are
/// cut so that both kinds fit:
///
/// - **Each function that changes something is complete.** Whatever happens, all of it is done or
///   nothing. No request calls more than one of them, so each can be one transaction.
///   [`release`](Self::release) comes on top, because a stream can end with any request.
/// - **All of them can fail,** and need `&mut self`, because a disk also reads into a cache.
/// - **[`list`](Self::list) returns many entries at once.** A disk may keep them in another order
///   than that of their names, and then has to read and sort the whole folder.
///
/// A number that does not exist, or that is of the other kind, gives [`Error::NotFound`]. The
/// server never passes one.
pub trait Store {
    /// Returns the folder that holds everything else.
    fn top(&mut self) -> Result<Node, Error>;

    /// Returns what is known about a file or folder.
    fn look(&mut self, number: Number) -> Result<Node, Error>;

    /// Finds something in a folder by its name.
    fn find(&mut self, folder: Number, name: &str) -> Result<Option<Node>, Error>;

    /// Returns whether a folder has nothing in it.
    fn is_empty(&mut self, folder: Number) -> Result<bool, Error>;

    /// Passes what is in a folder to `each`, in the order of the bytes of the names, until that
    /// returns `false`. It begins behind the name `after`, which need not exist. An empty one
    /// stands for the start.
    fn list(
        &mut self,
        folder: Number,
        after: &str,
        each: impl FnMut(&str, Node) -> bool,
    ) -> Result<(), Error>;

    /// Makes an empty file or folder. The folder has nothing with this name.
    ///
    /// # Errors
    /// [`FULL`](protocol::files::FULL) without room for it.
    fn make(
        &mut self,
        folder: Number,
        name: &str,
        kind: EntryKind,
        time: u64,
    ) -> Result<Node, Error>;

    /// Removes a file or an empty folder. A file that somebody holds loses only its name.
    fn remove(&mut self, folder: Number, name: &str, time: u64) -> Result<(), Error>;

    /// Moves something from one folder and name to another one. What is there is removed in the
    /// same step. It is no folder with something in it, and not the same file or folder. The new
    /// place does not lie in what moves.
    ///
    /// # Errors
    /// [`FULL`](protocol::files::FULL) without room for the name.
    fn rename(&mut self, from: (Number, &str), to: (Number, &str), time: u64) -> Result<(), Error>;

    /// Copies the bytes of a file from `position` on. Returns how many, which is less than asked
    /// for only at the end of the file.
    fn read(&mut self, file: Number, position: u64, bytes: &mut [u8]) -> Result<usize, Error>;

    /// Writes bytes to a file from `position` on. If that is behind the end, there are zeros in
    /// between. Returns how many it has taken: at least one, and fewer than all only if there is
    /// no more room.
    ///
    /// # Errors
    /// [`FULL`](protocol::files::FULL) without room for the first byte, and for all zeros before
    /// it. The file has not changed then.
    fn write(
        &mut self,
        file: Number,
        position: u64,
        bytes: &[u8],
        time: u64,
    ) -> Result<usize, Error>;

    /// Takes all bytes out of a file. Returns what is known about it then, so that nothing can
    /// fail after the change.
    fn clear(&mut self, file: Number, time: u64) -> Result<Node, Error>;

    /// Keeps a file until somebody calls [`release`](Self::release) as often as this, also if it
    /// is removed.
    fn hold(&mut self, file: Number) -> Result<(), Error>;

    /// Undoes one [`hold`](Self::hold).
    fn release(&mut self, file: Number) -> Result<(), Error>;

    /// Returns how much room there is.
    fn space(&mut self) -> Result<Space, Error>;

    /// Sets the time of the folder that holds everything else, for a change that this store does
    /// not see.
    fn touch_top(&mut self, time: u64) -> Result<(), Error>;

    /// Returns whether anything can be changed.
    fn is_writable(&self) -> bool;
}

/// No disk. It has no values, so a server with this type keeps everything in RAM.
#[derive(Clone, Copy, Debug)]
pub enum NoDisk {}

/// Implements functions that nobody can call.
macro_rules! never {
    ($(fn $name:ident($($argument:ty),*) -> $result:ty;)*) => {
        $(fn $name(&mut self, $(_: $argument),*) -> $result {
            match *self {}
        })*
    };
}

impl Store for NoDisk {
    never! {
        fn top() -> Result<Node, Error>;
        fn look(Number) -> Result<Node, Error>;
        fn find(Number, &str) -> Result<Option<Node>, Error>;
        fn is_empty(Number) -> Result<bool, Error>;
        fn list(Number, &str, impl FnMut(&str, Node) -> bool) -> Result<(), Error>;
        fn make(Number, &str, EntryKind, u64) -> Result<Node, Error>;
        fn remove(Number, &str, u64) -> Result<(), Error>;
        fn rename((Number, &str), (Number, &str), u64) -> Result<(), Error>;
        fn read(Number, u64, &mut [u8]) -> Result<usize, Error>;
        fn write(Number, u64, &[u8], u64) -> Result<usize, Error>;
        fn clear(Number, u64) -> Result<Node, Error>;
        fn hold(Number) -> Result<(), Error>;
        fn release(Number) -> Result<(), Error>;
        fn space() -> Result<Space, Error>;
        fn touch_top(u64) -> Result<(), Error>;
    }

    fn is_writable(&self) -> bool {
        match *self {}
    }
}
