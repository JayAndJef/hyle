//! The numbers of errors that a C program knows, and which one belongs to an error of a server.

use protocol::files::{
    DISK_FAILED, FULL, IS_A_FOLDER, NOT_A_FOLDER, NOT_A_LINK, NOT_EMPTY, OTHER_PLACE,
    PATH_TOO_LONG, TOO_FAR, TOO_MANY_LINKS,
};
use protocol::{Error, Failure, pipes};

/// A number for `errno`. They are those of Linux on this processor, because `musl` has them.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Errno(pub u16);

/// Makes the constants.
macro_rules! numbers {
    ($($(#[$text:meta])* $name:ident = $number:literal;)*) => {
        impl Errno {
            $($(#[$text])* pub const $name: Self = Self($number);)*
        }
    };
}

numbers! {
    /// Not permitted.
    EPERM = 1;
    /// No such file or folder.
    ENOENT = 2;
    /// No such program.
    ESRCH = 3;
    /// A signal came first.
    EINTR = 4;
    /// Something does not work.
    EIO = 5;
    /// No such device.
    ENXIO = 6;
    /// Too many words.
    E2BIG = 7;
    /// Not a program.
    ENOEXEC = 8;
    /// No such descriptor.
    EBADF = 9;
    /// No child.
    ECHILD = 10;
    /// Not now.
    EAGAIN = 11;
    /// No memory.
    ENOMEM = 12;
    /// Not allowed.
    EACCES = 13;
    /// In use.
    EBUSY = 16;
    /// It exists already.
    EEXIST = 17;
    /// The two places are not on the same disk.
    EXDEV = 18;
    /// This kind of file cannot do that.
    ENODEV = 19;
    /// Not a folder.
    ENOTDIR = 20;
    /// A folder.
    EISDIR = 21;
    /// An argument that can never be right.
    EINVAL = 22;
    /// Too many in the whole system.
    ENFILE = 23;
    /// Too many descriptors.
    EMFILE = 24;
    /// Not a terminal.
    ENOTTY = 25;
    /// The file would be too large.
    EFBIG = 27;
    /// The disk is full.
    ENOSPC = 28;
    /// It has no position.
    ESPIPE = 29;
    /// Nobody can change it.
    EROFS = 30;
    /// Nobody reads.
    EPIPE = 32;
    /// The answer does not fit.
    ERANGE = 34;
    /// The name is too long.
    ENAMETOOLONG = 36;
    /// No locks.
    ENOLCK = 37;
    /// Missing.
    ENOSYS = 38;
    /// The folder is not empty.
    ENOTEMPTY = 39;
    /// Too many links.
    ELOOP = 40;
    /// The number is too large.
    EOVERFLOW = 75;
    /// The name has bytes that are not possible.
    EILSEQ = 84;
    /// Not possible here.
    ENOTSUP = 95;
    /// There are no connections of this kind.
    EAFNOSUPPORT = 97;
    /// The time is over.
    ETIMEDOUT = 110;
}

/// What a request was about. The same error of a server means different things.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum About {
    /// A path.
    Path,
    /// A path at which something changes.
    Change,
    /// An open stream.
    Stream,
    /// Making a pipe.
    Pipe,
    /// Another program.
    Program,
    /// Making a program.
    NewProgram,
    /// Memory.
    Memory,
    /// Anything else, such as the time.
    Other,
}

impl About {
    /// Returns the number for a failure, as the table in `docs/spec/unix-functions.md` has it.
    #[must_use]
    pub fn errno(self, failure: Failure) -> Errno {
        let Failure::Error(error) = failure else {
            return Errno::EIO;
        };
        match error {
            Error::InvalidArgument(_) => Errno::EINVAL,
            Error::NotFound => match self {
                Self::Path | Self::Change => Errno::ENOENT,
                Self::Stream => Errno::EBADF,
                Self::Program | Self::NewProgram => Errno::ESRCH,
                Self::Memory => Errno::ENOMEM,
                Self::Pipe | Self::Other => Errno::EIO,
            },
            Error::NotAllowed => match self {
                Self::Stream => Errno::EBADF,
                Self::Program | Self::NewProgram => Errno::EPERM,
                Self::Path | Self::Change | Self::Pipe | Self::Memory | Self::Other => {
                    Errno::EACCES
                }
            },
            Error::AlreadyExists => Errno::EEXIST,
            Error::LimitReached => match self {
                Self::Path | Self::Change | Self::Stream | Self::Pipe => Errno::EMFILE,
                Self::Memory => Errno::ENOMEM,
                Self::Program | Self::NewProgram | Self::Other => Errno::EAGAIN,
            },
            Error::OutOfMemory => Errno::ENOMEM,
            Error::NotYet => Errno::EAGAIN,
            Error::Gone | Error::UnknownOperation => Errno::EIO,
            Error::Other(_) if self == Self::Pipe && error == pipes::FULL => Errno::ENFILE,
            Error::Other(_) => own(error),
        }
    }
}

/// Returns the number for an error that only `files` has.
fn own(error: Error) -> Errno {
    const TABLE: [(Error, Errno); 10] = [
        (NOT_A_FOLDER, Errno::ENOTDIR),
        (IS_A_FOLDER, Errno::EISDIR),
        (NOT_EMPTY, Errno::ENOTEMPTY),
        (FULL, Errno::ENOSPC),
        (TOO_FAR, Errno::EFBIG),
        (PATH_TOO_LONG, Errno::ENAMETOOLONG),
        (DISK_FAILED, Errno::EIO),
        (OTHER_PLACE, Errno::EXDEV),
        (NOT_A_LINK, Errno::EINVAL),
        (TOO_MANY_LINKS, Errno::ELOOP),
    ];
    let found = TABLE.iter().find(|(one, _)| *one == error);
    found.map_or(Errno::EIO, |(_, errno)| *errno)
}

/// What a request of the library gives: a number, or an error.
pub type Answer = Result<u64, Errno>;

/// Returns the one word that the library expects: the number, or an error below 0.
#[must_use]
pub fn word(answer: Answer) -> i64 {
    match answer {
        // No answer is that large: the highest are addresses, which have 47 bits.
        Ok(number) => i64::try_from(number).unwrap_or(i64::MAX),
        Err(Errno(number)) => -i64::from(number),
    }
}
