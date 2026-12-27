//! Starting one program, with everything that the page of the shell gives it.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use protocol::files::{How, IS_A_FOLDER, NOT_A_FOLDER, Place, Rights, SERVICE, TOO_MANY_LINKS};
use protocol::memory::{Limit, PAGE_SIZE};
use protocol::network;
use protocol::programs::{Permission, Priority};
use protocol::start_page::Streams;
use protocol::{Error, Failure, Name, ProgramNumber, clock, log, pipes, power, random};
use runtime::files::Opened;
use runtime::root::{Loaded, MarkError, RootCalls, Settings, StartError, is_unix};

use crate::allow::Permissions;
use crate::ending::Problem;
use crate::running::{Shell, Signals};
use crate::{FOLDERS, PROGRAMS};

/// The most Pages that a program for Hyle gets. A Unix program shares its part with its copies, so it
/// can need more.
const MAX_PAGES: u64 = 16_384;

/// The priority of every program.
const PRIORITY: u64 = 20;

/// What only some files in `/bin` get.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Extra {
    /// Looking at other programs.
    Inspect,
    /// Connecting to the service with this name.
    Service(&'static str),
    /// The same as with `allow network`.
    Network,
}

/// Which files these are, by their names in `/bin`.
const EXTRAS: [(&str, Extra); 9] = [
    ("ps", Extra::Inspect),
    ("free", Extra::Inspect),
    ("reboot", Extra::Service(power::SERVICE)),
    ("shutdown", Extra::Service(power::SERVICE)),
    ("log", Extra::Service(log::SERVICE)),
    ("net", Extra::Network),
    ("ping", Extra::Network),
    ("host", Extra::Network),
    ("fetch", Extra::Network),
];

/// What the programs of a pipeline share: the memory, and who is in front at the terminal.
///
/// All of them together get half of what the shell has left, in equal parts. The shell reads the
/// file of a program into its own memory first, and may need more for that than before. So this
/// counts again for each one, with what is left then.
#[derive(Clone, Copy, Debug)]
pub struct Share {
    /// How many commands the pipeline has.
    commands: u64,
    /// How many programs have got their part.
    given: u64,
    /// The part of the next one, in Pages. It is never larger than that of one before it.
    most: u64,
    /// Whether a Unix program is among those that run. The first one is in front.
    pub(crate) has_unix: bool,
}

impl Share {
    /// Nobody has got anything yet.
    pub fn new(commands: usize) -> Self {
        Self {
            commands: u64::try_from(commands).unwrap_or(u64::MAX),
            given: 0,
            most: u64::MAX,
            has_unix: false,
        }
    }

    /// Returns how many Pages the next program gets, if the shell has `left`.
    fn next(&mut self, left: u64, is_unix: bool) -> u64 {
        // Of 2 parts for each command, one is for the program and one stays with the shell.
        // Those before have taken theirs.
        let parts = self.commands.saturating_mul(2).saturating_sub(self.given);
        self.most = self.most.min(left.checked_div(parts).unwrap_or(0));
        self.given = self.given.saturating_add(1);
        if is_unix {
            self.most
        } else {
            self.most.min(MAX_PAGES)
        }
    }
}

/// The streams of a new program.
#[derive(Clone, Copy, Default)]
pub struct Given {
    /// Which ones they are.
    pub streams: Streams,
    /// Whether everything goes to the end of the file for `stdout`.
    pub appends_stdout: bool,
    /// The same for `stderr`.
    pub appends_stderr: bool,
}

/// A program that has been started.
#[derive(Clone, Copy)]
pub struct Started {
    /// Its number.
    pub program: ProgramNumber,
    /// Whether it is a Unix program, which can handle Ctrl+C.
    pub is_unix: bool,
}

/// A file that can be tried as a program. The shell uses its path only once, to open it. All that
/// it finds out later is about this open file, so nobody can exchange it in between.
struct Found<'a, C> {
    /// Its path, for the name in lists.
    path: String,
    /// The open file.
    opened: Opened<'a, C>,
    /// Whether it lies in `/bin` or `/usr`. Otherwise its program is untrusted.
    is_trusted: bool,
    /// What it gets besides the usual.
    extra: Option<Extra>,
}

impl<'a, C: RootCalls, S: Signals> Shell<'a, C, S> {
    /// Starts the program that the first word names. If something fails, nothing of it is left.
    ///
    /// # Errors
    /// Says what has failed.
    pub(crate) fn start(
        &self,
        words: &[String],
        permissions: Permissions,
        given: &Given,
        share: &mut Share,
    ) -> Result<Started, Problem> {
        let found = self.find(words.first().map_or("", String::as_str))?;
        let loaded = self.load(&found, share);
        // It fails only if the server has ended, and the stream with it.
        let _ = found.opened.stream.close();
        let (loaded, is_unix) = loaded?;
        let program = loaded.program;
        let started = Started { program, is_unix };
        self.allow_network(program, &found, permissions)
            .and_then(|()| self.finish(&loaded, &found, words, given, is_unix, share.has_unix))
            .inspect_err(|_| {
                let root = self.command.root();
                // Both fail only if the root program has forgotten it already.
                let _ = root.stop(program);
                let _ = root.wait(program);
                self.take_back(started, &given.streams);
            })?;
        Ok(started)
    }

    /// Finds the file of a command, and opens it.
    fn find(&self, name: &str) -> Result<Found<'a, C>, Problem> {
        if name.contains('/') {
            return match self.files.open(name, How::Read) {
                Ok(opened) => self.judge(name.into(), opened),
                Err(Failure::Error(Error::NotFound)) => Err(Problem::NoFile),
                Err(Failure::Error(error)) if error == NOT_A_FOLDER => {
                    Err(Problem::NoProgram("a part of the path is not a folder"))
                }
                Err(Failure::Error(error)) if error == IS_A_FOLDER => {
                    Err(Problem::NoProgram("is a folder"))
                }
                Err(failure) => Err(Problem::Failed("the file cannot be found", failure)),
            };
        }
        for folder in FOLDERS {
            let path = format!("{folder}/{name}");
            match self.files.open(&path, How::Read) {
                Ok(opened) => return self.judge(path, opened),
                // Such as a name that no file can have. Bash also looks only for files.
                Err(Failure::Error(Error::NotFound | Error::InvalidArgument(_))) => {}
                // The same goes for a circle of links.
                Err(Failure::Error(NOT_A_FOLDER | IS_A_FOLDER | TOO_MANY_LINKS)) => {}
                Err(failure) => {
                    return Err(Problem::Failed("the file cannot be found", failure));
                }
            }
        }
        Err(Problem::NoCommand)
    }

    /// Finds out what an open file may get as a program, by its place and its number.
    fn judge(&self, path: String, opened: Opened<'a, C>) -> Result<Found<'a, C>, Problem> {
        let details = match self.files.look_at_stream(opened.stream) {
            Ok(details) => details,
            Err(failure) => {
                let _ = opened.stream.close();
                return Err(Problem::Failed("the file cannot be found", failure));
            }
        };
        // Its path can end with another name, because of a link.
        let is_file = |name: &str| {
            let there = self.files.look_up(&format!("{PROGRAMS}/{name}"));
            // If this fails, nobody knows whether it is the same file. So it does not count as one.
            there.is_ok_and(|there| there.number.get() == details.number)
        };
        let extra = match details.place {
            Place::Bin => EXTRAS.iter().find(|(name, _)| is_file(name)),
            _ => None,
        };
        Ok(Found {
            path,
            opened,
            is_trusted: matches!(details.place, Place::Bin | Place::Usr),
            extra: extra.map(|(_, extra)| *extra),
        })
    }

    /// Makes a new program from its file, with the services that it may use. Also returns whether it
    /// is a Unix program.
    fn load(&self, found: &Found<'a, C>, share: &mut Share) -> Result<(Loaded, bool), Problem> {
        let memory = |failure| Problem::Failed("cannot be started", failure);
        let left = || -> Result<u64, Failure> {
            let usage = self.command.root().usage()?;
            Ok(usage.limit.get().saturating_sub(usage.used))
        };
        // The shell needs the file in its own memory for a moment, and while the heap grows, up
        // to three times as much. A large file that is no program must not end the shell.
        if found.opened.size.div_ceil(PAGE_SIZE) > left().map_err(memory)? / 4 {
            return Err(Problem::Failed(
                "the file is too large",
                Error::OutOfMemory.into(),
            ));
        }
        let file = self.files.read_rest(&found.opened);
        let file = file.map_err(|failure| Problem::Failed("cannot be read", failure))?;

        let is_unix = is_unix(&file);
        let pages = share.next(left().map_err(memory)?, is_unix);
        let too_little = || memory(Error::OutOfMemory.into());
        let name = |name| Name::new(name).ok_or_else(too_little);
        let mut services = Vec::from([
            (name(SERVICE)?, Permission::Connect),
            (name(clock::SERVICE)?, Permission::Connect),
            (name(pipes::SERVICE)?, Permission::Connect),
            (self.terminal_name, Permission::Connect),
        ]);
        if let Some(Extra::Service(extra)) = found.extra {
            services.push((name(extra)?, Permission::Connect));
        }
        if is_unix {
            services.push((name(random::SERVICE)?, Permission::Connect));
        }
        let settings = Settings {
            limit: Limit::new(pages).ok_or_else(too_little)?,
            priority: Priority::new(PRIORITY).ok_or_else(too_little)?,
            avx512: false,
            services: &services,
        };
        let loaded = self.command.root().load(&file, &settings);
        let loaded = loaded.map_err(|error| match error {
            StartError::Failed(failure) => memory(failure),
            StartError::Damaged(_) | StartError::TooManyEntries | StartError::OutsideMemory => {
                Problem::NoProgram("is not a program")
            }
        })?;
        Ok((loaded, is_unix))
    }

    /// Lets a new program use the network, as far as its file or the line says so. It does not
    /// matter whether `net` runs.
    fn allow_network(
        &self,
        program: ProgramNumber,
        found: &Found<'a, C>,
        permissions: Permissions,
    ) -> Result<(), Problem> {
        let connects = permissions.network || found.extra == Some(Extra::Network);
        let services = [
            ("network", network::SERVICE, connects),
            ("listen", network::LISTEN_SERVICE, permissions.listen),
        ];
        for (permission, service, is_allowed) in services {
            if !is_allowed {
                continue;
            }
            let failed = |failure| Problem::Failed("cannot be started", failure);
            let name = Name::new(service).ok_or(failed(Error::NotFound.into()))?;
            let root = self.command.root();
            root.allow(program, Permission::Connect, name)
                .map_err(|failure| match failure {
                    Failure::Error(Error::NotAllowed) => Problem::NothingToGive(permission),
                    failure => failed(failure),
                })?;
        }
        Ok(())
    }

    /// Gives a new program all that it gets besides its file, and lets it run. `has_front` says
    /// whether another one is in front at the terminal already.
    fn finish(
        &self,
        loaded: &Loaded,
        found: &Found<'a, C>,
        words: &[String],
        given: &Given,
        is_unix: bool,
        has_front: bool,
    ) -> Result<(), Problem> {
        let root = self.command.root();
        let program = loaded.program;
        let failed = |failure| Problem::Failed("cannot be started", failure);
        if !found.is_trusted {
            root.mark_untrusted(program).map_err(|error| match error {
                MarkError::NoProtection => Problem::NoProtection,
                MarkError::Failed(failure) => failed(failure),
            })?;
        }
        if let Some(name) = name_for_lists(&found.path) {
            root.set_name(program, name).map_err(failed)?;
        }
        if found.extra == Some(Extra::Inspect) {
            root.allow_inspect(program).map_err(failed)?;
        }
        // The current folder can have a path that is too long for a request, but `.` always
        // names it.
        self.files
            .let_into(program, "/", ".", Rights::ReadWrite)
            .map_err(|failure| Problem::Failed("cannot use the current folder", failure))?;
        let streams = &given.streams;
        for stream in [streams.stdin, streams.stdout, streams.stderr] {
            if let Some(stream) = self.command.stream(stream) {
                stream.let_in(program).map_err(failed)?;
            }
        }
        let argument = if is_unix {
            self.prepare_unix(loaded, words, given, has_front)
        } else {
            let words = words.iter().map(String::as_str);
            root.give_words(loaded, streams, words)
        };
        let argument = argument.map_err(failed)?;
        root.begin(program, loaded.start, argument).map_err(failed)
    }

    /// Ends all admissions that a program has not used, at every server where it had some.
    pub(crate) fn take_back(&self, Started { program, is_unix }: Started, streams: &Streams) {
        // It fails only if the server has ended, and with it all admissions.
        let _ = self.files.link().take_back(program);
        let streams = [streams.stdin, streams.stdout, streams.stderr];
        let mut services: Vec<Name> = streams.iter().flatten().map(|one| one.service).collect();
        if is_unix {
            services.push(self.terminal_name);
        }
        for service in services {
            if let Ok(link) = self.command.link(service) {
                let _ = link.take_back(program);
            }
        }
    }
}

/// Returns the name of a program for lists: the last part of its path, up to 24 bytes, with `_`
/// for each character that a name cannot have.
fn name_for_lists(path: &str) -> Option<Name> {
    let last = path.rsplit('/').find(|part| !part.is_empty())?;
    let allowed = |character: char| {
        if character.is_ascii_graphic() {
            character
        } else {
            '_'
        }
    };
    let name: String = last.chars().take(Name::MAX_LENGTH).map(allowed).collect();
    Name::new(&name)
}

#[cfg(test)]
mod tests {
    use alloc::vec::Vec;

    use super::{MAX_PAGES, Share};

    /// Returns the parts of a pipeline, one for each command, and whether it is a Unix program.
    /// Each program takes its part away from what is left.
    fn parts(mut left: u64, kinds: &[bool]) -> Vec<u64> {
        let mut share = Share::new(kinds.len());
        let mut parts = Vec::new();
        for is_unix in kinds {
            let part = share.next(left, *is_unix);
            left -= part;
            parts.push(part);
        }
        parts
    }

    #[test]
    fn only_a_unix_program_gets_more_than_the_limit() {
        assert_eq!(parts(100_000, &[true]), [50_000]);
        assert_eq!(parts(100_000, &[false]), [MAX_PAGES]);
        // Exactly the limit, and one more.
        assert_eq!(parts(2 * MAX_PAGES, &[false]), [MAX_PAGES]);
        assert_eq!(parts(2 * MAX_PAGES + 2, &[false]), [MAX_PAGES]);
        assert_eq!(parts(2 * MAX_PAGES + 2, &[true]), [MAX_PAGES + 1]);
        // Below it, both get the same.
        assert_eq!(parts(3_000, &[true]), parts(3_000, &[false]));
    }

    #[test]
    fn a_pipeline_never_gets_more_than_half() {
        for left in [0, 7, 3_000, 40_000, 1_000_000] {
            for kinds in 0..16_u32 {
                let kinds: Vec<bool> = (0..4).map(|place| kinds >> place & 1 == 1).collect();
                let parts = parts(left, &kinds);
                assert!(parts.iter().sum::<u64>() <= left / 2, "{left} {kinds:?}");
                for (part, is_unix) in parts.iter().zip(&kinds) {
                    let whole = left / 8;
                    let right = if *is_unix {
                        whole
                    } else {
                        whole.min(MAX_PAGES)
                    };
                    // What others leave goes to nobody.
                    assert_eq!(*part, right, "{left} {kinds:?}");
                }
            }
        }
    }
}
