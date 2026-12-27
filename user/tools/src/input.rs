//! Reading files and `stdin` piece by piece.

use core::num::NonZeroU64;

use protocol::Failure;
use protocol::files::How;
use protocol::streams::Kind;
use runtime::root::RootCalls;
use runtime::streams::Stream;

use crate::output::{Output, Stop};
use crate::tool::Tool;
use crate::tree::Tree;

/// How many bytes are read at once. So many fit into the buffer of a server.
pub const PIECE: usize = 1 << 16;

/// How many bytes `cp`, `cat` and `fetch` write into a file at once: as many as fit into a large
/// buffer of `files`, and a small one takes them in several requests. On a
/// disk, storing takes nearly as long for one byte as for all of these.
pub const LARGE_PIECE: usize = 1 << 18;

/// The name of `stdin` where a tool shows the names of files, as on Linux.
pub const STDIN_NAME: &str = "standard input";

/// Opens what the arguments of a tool name.
#[derive(Debug)]
pub struct Inputs<'t, 'a, C> {
    /// Has `stdin`.
    tool: &'t Tool<'a, C>,
    /// The files. Without a file server, `stdin` can still be read.
    tree: Result<Tree<'a, C>, Failure>,
}

impl<'t, 'a, C: RootCalls> Inputs<'t, 'a, C> {
    /// Connects to the file server.
    pub fn new(tool: &'t Tool<'a, C>) -> Self {
        Self {
            tool,
            tree: tool.files().map(Tree::new),
        }
    }

    /// Returns the files.
    ///
    /// # Errors
    /// If there is no file server.
    pub const fn tree(&self) -> Result<&Tree<'a, C>, Failure> {
        match &self.tree {
            Ok(tree) => Ok(tree),
            Err(failure) => Err(*failure),
        }
    }

    /// Opens a file, or `stdin` for `-`. If that leads nowhere, nothing is in it.
    ///
    /// # Errors
    /// Those of [`Tree::open`], and `NotFound` if there is no `stdin`.
    pub fn open<'p>(&self, path: &'p str) -> Result<Input<'p, 'a, C>, Failure> {
        let is_stdin = path == "-";
        let stream = if is_stdin {
            let stdin = self.tool.command.stdin();
            if stdin.is_none() && !self.tool.command.nowhere().stdin {
                return Err(protocol::Error::NotFound.into());
            }
            stdin
        } else {
            Some(self.tree()?.open(path, How::Read)?.stream)
        };
        Ok(Input {
            path,
            stream,
            is_stdin,
        })
    }
}

/// A file or `stdin` that is open for reading. A file is closed with this value, because a
/// program can have only 32 streams.
#[derive(Debug)]
pub struct Input<'p, 'a, C: RootCalls> {
    /// The argument, for messages.
    pub path: &'p str,
    /// Where the bytes come from, or `None` if there are none.
    stream: Option<Stream<'a, C>>,
    /// Whether this is `stdin`, which stays open.
    pub is_stdin: bool,
}

impl<C: RootCalls> Input<'_, '_, C> {
    /// Returns the number of the file, if this is one.
    pub fn file(&self) -> Option<NonZeroU64> {
        file_behind(self.stream.as_ref()?)
    }

    /// Reads the next bytes into `piece`, and returns them. None means the end. Before that, it
    /// sends the output so far.
    ///
    /// # Errors
    /// [`Stop::Failed`] after a message, and [`Stop::NoOutput`].
    pub fn read<'b>(
        &self,
        piece: &'b mut [u8],
        out: &mut Output<'_, '_, C>,
    ) -> Result<&'b [u8], Stop> {
        out.send()?;
        let Some(stream) = &self.stream else {
            return Ok(&[]);
        };
        match stream.read(piece) {
            Ok(count) => Ok(piece.get(..count).unwrap_or_default()),
            Err(failure) => Err(out.report(self.path, failure)),
        }
    }
}

impl<C: RootCalls> Drop for Input<'_, '_, C> {
    fn drop(&mut self) {
        if !self.is_stdin
            && let Some(stream) = &self.stream
        {
            // Nobody needs the file any more, so an error changes nothing.
            let _ = stream.close();
        }
    }
}

/// Returns the number of the file behind a stream.
pub fn file_behind<C: RootCalls>(stream: &Stream<'_, C>) -> Option<NonZeroU64> {
    match stream.kind() {
        Ok((Kind::File(number), _)) => Some(number),
        // Without an answer, reading or writing will say what is wrong.
        Ok(_) | Err(Failure::Error(_) | Failure::Malformed) => None,
    }
}
