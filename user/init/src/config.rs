//! Reading the two files with settings, see `docs/spec/settings.md`. The crate `settings` knows
//! the format. Here is what the values mean for `init`.

use alloc::format;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

use protocol::clock::Zone;
use protocol::files::How;
use protocol::{Error, Failure};
use runtime::files::{Files, Opened};
use runtime::root::RootCalls;
use settings::{MAX_FILE, Memory, Mistake};

use crate::plan::{KINDS, built_in};

/// The settings of the system, in the archive.
pub(crate) const SYSTEM_FILE: &str = "system.conf";

/// The settings of the user.
pub(crate) const USER_FILE: &str = "/home/settings.conf";

/// How many mistakes in one file the log names. A file can have 65,536.
const MOST_MISTAKES: usize = 20;

/// The mistakes in one file, for the log.
struct Mistakes {
    /// The name of the file.
    file: &'static str,
    /// The first ones.
    lines: Vec<String>,
    /// How many there are in all.
    count: usize,
}

impl Mistakes {
    /// Knows of none yet.
    const fn new(file: &'static str) -> Self {
        Self {
            file,
            lines: Vec::new(),
            count: 0,
        }
    }

    /// Notes one.
    fn add(&mut self, mistake: Mistake) {
        self.count = self.count.saturating_add(1);
        if self.lines.len() < MOST_MISTAKES {
            self.lines.push(format!("{}", mistake.in_file(self.file)));
        }
    }

    /// Returns what goes into the log.
    fn finish(mut self) -> Vec<String> {
        let more = self.count.saturating_sub(self.lines.len());
        if more > 0 {
            self.lines
                .push(format!("{} has {more} more mistakes", self.file));
        }
        self.lines
    }
}

/// What each program may use.
#[derive(Debug)]
pub(crate) struct Resources {
    /// One entry for each name in the settings.
    pub(crate) programs: [settings::Program<'static>; KINDS],
    /// How many Pages `init` can give away.
    free: u64,
}

impl Resources {
    /// Reads `system.conf`, or takes what is built in if there is none. `free` is how many Pages
    /// `init` can give away, and `width` that of the screen. Also returns what goes into the log.
    pub(crate) fn read(file: Option<&[u8]>, width: u32, free: u64) -> (Self, Vec<String>) {
        let built_in = built_in(width);
        let mut mistakes = Mistakes::new(SYSTEM_FILE);
        let file = file.unwrap_or_default();
        let mut programs = settings::system(file, &built_in, |mistake| mistakes.add(mistake));
        let mut lines = mistakes.finish();
        // This counts all devices, because nobody knows yet which ones there are.
        if pages(programs.iter()) > free
            && programs.map(|one| one.memory) != built_in.map(|one| one.memory)
        {
            for (program, built_in) in programs.iter_mut().zip(built_in) {
                program.memory = built_in.memory;
            }
            lines.push(format!(
                "{SYSTEM_FILE}: there are only {free} Pages, so no setting of the memory counts"
            ));
        }
        (Self { programs, free }, lines)
    }

    /// Returns how many Pages each program of this entry gets. `is_set_aside` says for the name of
    /// a program whether its number of Pages must stay free. The others leave it to the shares.
    pub(crate) fn pages(
        &self,
        program: &settings::Program<'_>,
        is_set_aside: impl Fn(&str) -> bool,
    ) -> u64 {
        match program.memory {
            Memory::Pages(pages) => pages,
            Memory::Share(share) => {
                let programs = self.programs.iter().filter(|one| is_set_aside(one.name));
                share.of(self.free.saturating_sub(pages(programs)))
            }
        }
    }
}

/// Returns the sum of all numbers of Pages, without the shares.
fn pages<'a>(programs: impl Iterator<Item = &'a settings::Program<'static>>) -> u64 {
    programs.fold(0, |sum: u64, program| {
        let pages = match program.memory {
            Memory::Pages(pages) => pages.saturating_mul(program.count.into()),
            Memory::Share(_) => 0,
        };
        sum.saturating_add(pages)
    })
}

/// The settings of the user, in the form in which others get them.
#[derive(Debug)]
pub(crate) struct User {
    /// For the start page of `keyboard`.
    pub(crate) keyboard: Vec<String>,
    /// For that of `screen`.
    pub(crate) screen: Vec<String>,
    /// For those of the shells.
    pub(crate) shell: Vec<String>,
    /// For `clock`.
    pub(crate) zone: Zone,
}

impl User {
    /// Takes the values over, because the file does not stay in memory.
    fn new(user: settings::User<'_>) -> Self {
        let font = user.font.height().map(|height| format!("font={height}"));
        let colours = format!("colours={}", user.colours.name());
        Self {
            keyboard: vec![format!("layout={}", user.layout.name())],
            screen: font.into_iter().chain([colours]).collect(),
            shell: vec![format!("prompt={}", user.prompt)],
            // The crate has checked it.
            zone: Zone::new(user.time_zone).unwrap_or_default(),
        }
    }

    /// Reads the settings from `/home/settings.conf`. Also returns what goes into the log.
    ///
    /// Without a file, and for each mistake, the value that is built in counts.
    pub(crate) fn read<C: RootCalls>(files: Files<'_, C>) -> (Self, Vec<String>) {
        match first_bytes(files, USER_FILE, MAX_FILE.saturating_add(1)) {
            Ok(file) => {
                let mut mistakes = Mistakes::new(USER_FILE);
                let user = settings::user(&file, |mistake| mistakes.add(mistake));
                (Self::new(user), mistakes.finish())
            }
            Err(Failure::Error(Error::NotFound)) => (Self::default(), Vec::new()),
            Err(failure) => {
                let line = format!("cannot read {USER_FILE}: {failure:?}");
                (Self::default(), vec![line])
            }
        }
    }
}

impl Default for User {
    fn default() -> Self {
        Self::new(settings::User::default())
    }
}

/// Reads the start of a file, up to `most` bytes. So a huge one cannot fill the memory.
fn first_bytes<C: RootCalls>(
    files: Files<'_, C>,
    path: &str,
    most: usize,
) -> Result<Vec<u8>, Failure> {
    let Opened { stream, .. } = files.open(path, How::Read)?;
    let mut contents = Vec::new();
    let mut part = vec![0; 4_096];
    let result = loop {
        match stream.read(&mut part) {
            Ok(0) => break Ok(contents),
            Ok(count) => contents.extend(part.iter().take(count)),
            Err(failure) => break Err(failure),
        }
        if contents.len() >= most {
            break Ok(contents);
        }
    };
    // Nobody needs it any more, so an error changes nothing.
    let _ = stream.close();
    result
}
