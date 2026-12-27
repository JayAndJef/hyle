//! Long random sequences, compared with a model.
//!
//! **How it works:** `init` and four more programs send requests in any order. For each one,
//! the [model](crate::model) says which answers the pages allow. Then the answer of the server
//! must be one of these, word by word, and with the right bytes in the buffer. After each step,
//! `space` must fit too. At the end, `init` goes through the whole tree and reads every file,
//! and when all others have ended, nothing of them may count any more.
//!
//! **What makes hard cases frequent:**
//! - There are few names, so paths collide often. `bin`, `home`, `tmp`, `usr`,
//!   `.` and `..` are among them.
//! - Links lead to what exists, to each other, to themselves or nowhere, and many paths go
//!   through one.
//! - Most sequences have 4 to 24 Pages for files, so the server is often full.
//!   `/tmp` has 2 to 12.
//! - Programs end in the middle, with all that they have created. New ones take their place.
//! - Some steps repeat a request until a limit is reached: 64 streams, and 256 admissions.
//! - In half of the sequences, some or all other programs have a small buffer, sometimes with
//!   only 4 Pages.
//! - Every step can name what does not exist, or be wrong in another way.
//!
//! **What the test does by itself,** because the pages leave the result open otherwise:
//! - If only some of the waiting streams have room, or if a message comes that is no request,
//!   the program sends `describe` before. Then the test asks which streams the program has.
//! - After a write to a stream that writes at the end of its file, it sets the position.
//!
//! **How often each answer comes** was measured in two runs in RAM. Every request succeeds more
//! than 100 times in a run. The rarest errors come 1 to 5 times each: a length of 0 or too many
//! bytes, a place too far behind the end for `write_now`, and a word that must be 0 and is not, in
//! requests with few other words. After a change of the weights, measure again: a case that never
//! comes is not tested.
#![expect(clippy::unwrap_used, reason = "a test fails by panicking")]

use proptest::collection::vec;
use proptest::prelude::*;
use proptest::sample::select;
use protocol::memory::Limit;
use protocol::streams;
use protocol::{Error, Message, ProgramNumber, TypedRequest};
use runtime::either::Either;
use runtime::stand_in::StandIn;

use crate::common::*;
use crate::model::{About, MAX_STREAMS, Model, Request, Text, Way, pattern};
use crate::place::{self, ON_DISK};

/// How many programs there are besides `init`.
const OTHERS: usize = 4;

/// The program that only asks for `space`. Nobody names it.
const WATCHER: u64 = 19;

/// The number of the first program.
const FIRST: u64 = 20;

/// The first number of programs that never exist.
const FAR: u64 = 100_000;

/// The number of the first program that only has a buffer. With 16 of these, everybody else has a
/// small one, and with 64 a very small one.
const STRANGERS: u64 = 50_000;

/// What `admit_to` gets for a new program: top folder, current folder, and rights.
type Folders = (Text, Text, u64);

/// One thing that happens. A number for a program is a position in the list of those that run.
/// Numbers of streams and programs in the requests are chosen among those that exist, by
/// [`Runner::choose`].
#[derive(Clone, Debug)]
enum Step {
    /// A program sends a request.
    Ask(usize, Request),
    /// A program opens a file until it cannot any more. Then it closes some streams.
    OpenMany(usize, u8, usize),
    /// A program admits others to a stream, until too many admissions wait.
    AdmitMany(usize, u64),
    /// A program admits one that it has created to all its streams.
    AdmitToAll(usize),
    /// A program ends with all that it has created, and a new one takes the place of each.
    Replace(usize, usize, Option<Folders>),
    /// So many seconds and billionths of a second pass.
    Tick(u64, u32),
}

/// The first byte of a path that [`Runner::choose_path`] replaces by one that exists. No text
/// can have this byte. The next one says which.
const EXISTS: u8 = 0xfe;
/// The same for a file that exists.
const IS_FILE: u8 = 0xfd;
/// The same for a folder that exists.
const IS_FOLDER: u8 = 0xfb;
/// The same for a new or old name in a folder that exists. The third byte is the name.
const IN_FOLDER: u8 = 0xfc;
/// The same for a link that exists.
const IS_LINK: u8 = 0xfa;
/// The same for a path that goes on behind a link. The third byte says how.
const BEHIND_LINK: u8 = 0xf9;

/// What [`BEHIND_LINK`] puts behind the path of a link.
const BEHIND: [&str; 6] = ["/", "/a", "/b", "/..", "/../a", "/."];

/// A path that exists, or that could be made.
fn path() -> impl Strategy<Value = Text> {
    prop_oneof![
        4 => any::<u8>().prop_map(|which| Text(vec![EXISTS, which])),
        3 => any::<u8>().prop_map(|which| Text(vec![IS_FILE, which])),
        3 => any::<u8>().prop_map(|which| Text(vec![IS_FOLDER, which])),
        6 => (any::<u8>(), select(b"ab".to_vec()))
            .prop_map(|(which, name)| Text(vec![IN_FOLDER, which, name])),
        2 => any::<u8>().prop_map(|which| Text(vec![IS_LINK, which])),
        3 => (any::<u8>(), 0..BEHIND.len() as u8)
            .prop_map(|(which, how)| Text(vec![BEHIND_LINK, which, how])),
        6 => any_path(),
    ]
    .boxed()
}

/// A path in the way in which people write it, or wrong.
fn any_path() -> impl Strategy<Value = Text> {
    let names = prop_oneof![
        8 => Just("a"),
        6 => Just("b"),
        1 => Just("ab"),
        2 => Just("home"),
        1 => Just("bin"),
        2 => Just("tmp"),
        1 => Just("usr"),
        3 => Just(".."),
        1 => Just("."),
    ];
    let slashes = prop_oneof![15 => Just("/"), 1 => Just("//")];
    let start = prop_oneof![
        5 => Just(""),
        5 => Just("/"),
        1 => Just("/home/"),
        1 => Just("/tmp/"),
    ];
    let end = prop_oneof![9 => Just(""), 1 => Just("/")];
    let right = (start, vec((names, slashes), 0..4), end).prop_map(|(start, names, end)| {
        let mut path = String::from(start);
        for (index, (name, slashes)) in names.iter().enumerate() {
            if index > 0 {
                path += slashes;
            }
            path += name;
        }
        path += end;
        // An empty path is one of the wrong ones.
        Text::new(if path.is_empty() { "." } else { &path })
    });
    let wrong = select(vec![
        Text::new(""),
        Text::new("a\0"),
        Text::new("a:b"),
        Text::new(b"a/\xff"),
        Text::new([b'n'; 253]),
        Text::new([b'/'; 1_025]),
    ]);
    prop_oneof![40 => right, 1 => wrong]
}

/// The target of a link. Nobody checks it before somebody follows the link.
fn target() -> impl Strategy<Value = Text> {
    let odd = select(vec![
        Text::new("a:b"),
        Text::new([b'n'; 253]),
        Text::new([b'/'; 1_024]),
        Text::new("a/"),
        Text::new("/"),
        Text::new(".."),
        Text::new("../../../a"),
    ]);
    prop_oneof![5 => path(), 6 => any_path(), 2 => odd]
}

/// Top folder, current folder and rights. Most of them work.
fn folders() -> impl Strategy<Value = Folders> {
    let both = prop_oneof![
        8 => Just((Text::new("/"), Text::new("/"))),
        2 => Just((Text::new("/"), Text::new("/home"))),
        2 => Just((Text::new("/home"), Text::new("/home"))),
        3 => path().prop_map(|path| (path.clone(), path)),
        1 => path().prop_map(|path| (Text::new("/"), path)),
        3 => (path(), path()),
    ];
    let rights = prop_oneof![20 => Just(READ_WRITE), 4 => Just(READ_ONLY), 1 => 0..5_u64];
    (both, rights).prop_map(|((top, current), rights)| (top, current, rights))
}

fn how() -> impl Strategy<Value = u64> {
    prop_oneof![
        5 => Just(FOR_READING),
        2 => Just(FOR_WRITING),
        8 => Just(FOR_READING | FOR_WRITING | MAKE),
        3 => Just(FOR_WRITING | MAKE | EMPTY),
        3 => Just(FOR_READING | FOR_WRITING | MAKE | AT_THE_END),
        2 => Just(FOR_WRITING | MAKE | MUST_BE_NEW),
        1 => Just(FOR_READING | FOR_WRITING | DO_NOT_FOLLOW),
        1 => Just(FOR_WRITING | MAKE | DO_NOT_FOLLOW),
        1 => Just(FOR_READING | MAKE),
        2 => 0..135_u64,
    ]
}

/// Lengths that end near the end of a Page, or are wrong.
fn count() -> impl Strategy<Value = u64> {
    prop_oneof![
        6 => 1..20_u64,
        4 => 4_090..4_102_u64,
        3 => 1..20_000_u64,
        2 => 65_530..65_540_u64,
        2 => 262_138..262_145_u64,
        1 => select(vec![0, 65_537, 262_145, u64::MAX]),
    ]
}

fn position() -> impl Strategy<Value = u64> {
    let gap = 1_u64 << 20;
    prop_oneof![
        6 => 0..20_u64,
        5 => 4_090..4_102_u64,
        3 => 0..60_000_u64,
        2 => gap - 2..gap + 20,
        1 => select(vec![(1 << 48) - 1, 1 << 48, u64::MAX]),
    ]
}

/// How `read` and `write` are asked.
fn way() -> impl Strategy<Value = Way> {
    prop_oneof![
        4 => Just(Way::Plain),
        1 => Just(Way::Now),
        3 => position().prop_map(Way::At),
    ]
}

/// How far `seek` goes.
fn distance() -> impl Strategy<Value = i64> {
    let edges = [i64::MIN, i64::MAX, 1 << 48, (1 << 48) - 1, -(1 << 48)];
    prop_oneof![
        6 => -20..20_i64,
        2 => -5_000..5_000_i64,
        1 => select(edges.to_vec()),
    ]
}

/// A path, or a stream that `Runner::choose` picks.
fn about() -> impl Strategy<Value = About> {
    prop_oneof![
        5 => path().prop_map(About::Path),
        3 => (0..100_u64).prop_map(About::Stream),
    ]
}

/// The seconds for `set_time`.
fn seconds() -> impl Strategy<Value = u64> {
    prop_oneof![
        8 => 0..5_000_u64,
        2 => select(vec![(1 << 48) - 1, 1 << 48, u64::MAX]),
    ]
}

/// Word 4 of `set_time`.
fn billionths() -> impl Strategy<Value = u64> {
    let itself = THE_LINK_ITSELF;
    let wrong = vec![1_000_000_000, itself | 1_000_000_000, 1 << 33, u64::MAX];
    prop_oneof![
        8 => 0..1_000_000_000_u64,
        5 => (0..1_000_000_000_u64).prop_map(move |more| itself | more),
        1 => select(wrong),
    ]
}

/// One of the requests about links, sizes and times.
fn newer_request() -> impl Strategy<Value = Request> {
    let stream = || 0..100_u64;
    let from = prop_oneof![20 => 0..=2_u64, 1 => 3..5_u64];
    let itself = prop_oneof![20 => 0..=1_u64, 1 => 2..4_u64];
    let name = prop_oneof![
        8 => Just(Text::new("")),
        8 => select(["a", "aa", "bin", "h"].map(Text::new).to_vec()),
        1 => select(vec![Text::new(".."), Text::new([b'n'; 253])]),
    ];
    prop_oneof![
        16 => (target(), path()).prop_map(|(target, path)| Request::MakeLink { target, path }),
        5 => path().prop_map(|path| Request::ReadLink { path }),
        8 => (about(), itself).prop_map(|(about, itself)| Request::LookAt { about, itself }),
        7 => (about(), seconds(), billionths())
            .prop_map(|(about, seconds, rest)| Request::SetTime { about, seconds, rest }),
        5 => (path(), name).prop_map(|(path, after)| Request::Entries { path, after }),
        5 => path().prop_map(|path| Request::SpaceAt { path }),
        6 => (stream(), distance(), from)
            .prop_map(|(stream, by, from)| Request::Seek { stream, by, from }),
        8 => (stream(), position())
            .prop_map(|(stream, size)| Request::SetSize { stream, size }),
        2 => (stream(), 0..5_u64)
            .prop_map(|(stream, directions)| Request::Ready { stream, directions }),
        1 => Just(Request::Listen),
    ]
}

/// A request that can be right.
fn request() -> impl Strategy<Value = Request> {
    // `Runner::choose` gives these numbers a meaning.
    let stream = || 0..100_u64;
    let program = || 0..100_u64;
    let protocol = 5..=6_u64;
    let kind = prop_oneof![8 => Just(FILE), 6 => Just(FOLDER_KIND), 1 => 0..4_u64];
    let name = prop_oneof![
        8 => Just(Text::new("")),
        8 => select(["a", "aa", "bin", "h"].map(Text::new).to_vec()),
        1 => select(vec![Text::new(".."), Text::new("a/b"), Text::new([b'n'; 253])]),
    ];
    let files = prop_oneof![
        1 => protocol.clone().prop_map(Request::Describe),
        1 => protocol.prop_map(Request::Buffer),
        14 => (path(), how()).prop_map(|(path, how)| Request::Open { path, how }),
        5 => (path(), name).prop_map(|(path, after)| Request::List { path, after }),
        14 => path().prop_map(|path| Request::MakeFolder { path }),
        8 => (path(), kind).prop_map(|(path, kind)| Request::Remove { path, kind }),
        12 => (path(), path()).prop_map(|(old, new)| Request::Rename { old, new }),
        5 => path().prop_map(|path| Request::LookUp { path }),
        6 => (program(), folders()).prop_map(|(program, (top, current, rights))| {
            Request::AdmitTo { program, top, current, rights }
        }),
        4 => path().prop_map(|path| Request::SetFolder { path }),
        2 => Just(Request::Folder),
        1 => Just(Request::Space),
    ];
    let streams = prop_oneof![
        6 => (stream(), position())
            .prop_map(|(stream, position)| Request::MoveTo { stream, position }),
        9 => (stream(), count(), way())
            .prop_map(|(stream, most, way)| Request::Read { stream, most, way }),
        14 => (stream(), count(), any::<u8>(), way()).prop_map(|(stream, count, first, way)| {
            Request::Write { stream, count, first, way }
        }),
        5 => stream().prop_map(|stream| Request::Close { stream }),
        6 => (stream(), program())
            .prop_map(|(stream, program)| Request::Admit { stream, program }),
        2 => program().prop_map(|program| Request::TakeBack { program }),
        2 => stream().prop_map(|stream| Request::Kind { stream }),
    ];
    // In boxes, because the type of all this is too large for the stack otherwise.
    prop_oneof![7 => files.boxed(), 4 => streams.boxed(), 5 => newer_request().boxed()]
}

fn step() -> impl Strategy<Value = Step> {
    let who = || 0..=OTHERS;
    let unknown = select(vec![
        0,
        0x5_0002,
        0x5_001a,
        0x6_0025,
        0x7_0010,
        0x1_0006_0010,
    ]);
    let odd = prop_oneof![
        1 => unknown.prop_map(Request::Unknown),
        2 => request().prop_map(|request| Request::Spoiled(Box::new(request))),
    ];
    prop_oneof![
        100 => (who(), request()).prop_map(|(who, request)| Step::Ask(who, request)),
        2 => (who(), odd).prop_map(|(who, request)| Step::Ask(who, request)),
        1 => (who(), any::<u8>(), 0..4_usize)
            .prop_map(|(who, which, closed)| Step::OpenMany(who, which, closed)),
        2 => who().prop_map(Step::AdmitToAll),
        1 => (who(), 0..100_u64).prop_map(|(who, stream)| Step::AdmitMany(who, stream)),
        4 => (who(), who(), prop::option::weighted(0.95, folders()))
            .prop_map(|(who, creator, folders)| Step::Replace(who, creator, folders)),
        6 => (0..50_u64, 0..1_000_000_000_u32)
            .prop_map(|(seconds, billionths)| Step::Tick(seconds, billionths)),
    ]
}

/// A program that runs.
struct Member<'w, 'a> {
    program: Program<'w, 'a>,
    /// Its creator. 0 for `init`.
    creator: u64,
}

/// The server and the model, side by side.
struct Runner<'w, 'a> {
    world: &'w World<'a>,
    model: Model,
    /// Those that run. `init` is always the first.
    members: Vec<Member<'w, 'a>>,
    watcher: Program<'w, 'a>,
    /// The number of the next program.
    next: u64,
}

/// Turns an answer into what a [`Verdict`](crate::model::Verdict) is about.
fn outcome(answer: Result<[u64; 4], Error>) -> Result<(), Error> {
    answer.map(|_| ())
}

impl<'w, 'a> Runner<'w, 'a> {
    /// Starts with `init` alone.
    fn new(world: &'w World<'a>, limit: u64, tmp: u64) -> Self {
        let mut runner = Self {
            world,
            model: Model::new(limit, tmp, START),
            members: vec![Member {
                program: world.new_program(1, 1),
                creator: 0,
            }],
            watcher: world.new_program(WATCHER, 1),
            next: FIRST,
        };
        runner.model.begin(WATCHER, Some(1));
        runner.check_space();
        runner
    }

    /// Compares `space`.
    fn check_space(&mut self) {
        let words = self.watcher.ask(SPACE, &[]).unwrap();
        self.model.carry_out(WATCHER, &Request::Space, words, &[]);
    }

    /// Puts streams, programs and paths that exist into a request, most of the time.
    fn choose(&self, who: u64, request: &mut Request) {
        if let Request::Spoiled(request) = request {
            return self.choose(who, request);
        }
        match request {
            Request::Open { path, .. }
            | Request::List { path, .. }
            | Request::MakeFolder { path }
            | Request::Remove { path, .. }
            | Request::LookUp { path }
            | Request::LookAt {
                about: About::Path(path),
                ..
            }
            | Request::SetTime {
                about: About::Path(path),
                ..
            }
            | Request::ReadLink { path }
            | Request::Entries { path, .. }
            | Request::SpaceAt { path }
            | Request::SetFolder { path } => self.choose_path(who, path),
            Request::MakeLink { target, path } => {
                self.choose_path(who, target);
                self.choose_path(who, path);
            }
            Request::Rename { old, new } => {
                self.choose_path(who, old);
                self.choose_path(who, new);
            }
            Request::AdmitTo { top, current, .. } => {
                self.choose_path(who, top);
                self.choose_path(who, current);
            }
            _ => {}
        }
        match request {
            Request::MoveTo { stream, .. }
            | Request::Read { stream, .. }
            | Request::Write { stream, .. }
            | Request::Close { stream }
            | Request::Seek { stream, .. }
            | Request::SetSize { stream, .. }
            | Request::Ready { stream, .. }
            | Request::LookAt {
                about: About::Stream(stream),
                ..
            }
            | Request::SetTime {
                about: About::Stream(stream),
                ..
            }
            | Request::Kind { stream } => *stream = self.choose_stream(who, *stream),
            Request::AdmitTo { program, .. } | Request::TakeBack { program } => {
                *program = self.choose_program(who, *program);
            }
            Request::Admit { stream, program } => {
                *stream = self.choose_stream(who, *stream);
                *program = self.choose_program(who, *program);
            }
            _ => {}
        }
    }

    /// Replaces a path that only says which one of those that exist is meant.
    fn choose_path(&self, who: u64, path: &mut Text) {
        let (kind, which, name) = match path.0[..] {
            [kind @ (EXISTS | IS_FILE | IS_FOLDER | IS_LINK), which] => {
                (kind, which, String::new())
            }
            [IN_FOLDER, which, name] => (IN_FOLDER, which, format!("/{}", char::from(name))),
            [BEHIND_LINK, which, how] => (IS_LINK, which, BEHIND[usize::from(how)].into()),
            _ => return,
        };
        let mut seen = self.model.seen_by(who);
        seen.retain(|(path, seen)| {
            // Nobody can rename the first folders, and few can use `/bin`. So they are rare.
            let is_first = match kind {
                IN_FOLDER => ["/bin", "/usr"].contains(&path.as_str()),
                _ => ["/", "/bin", "/usr", "/home", "/tmp"].contains(&path.as_str()),
            };
            let is_kind = match kind {
                EXISTS => true,
                IS_FILE => *seen == FILE,
                IS_LINK => *seen == LINK,
                _ => *seen == FOLDER_KIND,
            };
            is_kind && (!is_first || which % 8 == 0)
        });
        let chosen = seen.get(usize::from(which) % seen.len().max(1));
        let mut chosen = chosen.map_or("/a", |(path, _)| path).to_owned();
        if !name.is_empty() {
            chosen = format!("{}{name}", chosen.trim_end_matches('/'));
        }
        *path = Text::new(chosen);
    }

    /// Returns one of the program's own streams, one of all, or one that does not exist.
    fn choose_stream(&self, who: u64, choice: u64) -> u64 {
        let pick = |streams: Vec<u64>| {
            let index = choice as usize % streams.len().max(1);
            streams.get(index).copied()
        };
        let stream = match choice {
            0..85 => pick(self.model.streams_of(who)),
            85..95 => pick(self.model.streams()),
            95..97 => None,
            _ => Some(u64::MAX),
        };
        stream.unwrap_or(0)
    }

    /// Returns a program that `who` has created, any that runs, the one that comes next, one that
    /// never comes, or a number that no program can have.
    fn choose_program(&self, who: u64, choice: u64) -> u64 {
        let created = self.members.iter().filter(|member| member.creator == who);
        let created: Vec<_> = created.map(|member| member.program.number).collect();
        let choice_index = choice as usize;
        match choice {
            0..50 if !created.is_empty() => created[choice_index % created.len()],
            0..80 => {
                self.members[choice_index % self.members.len()]
                    .program
                    .number
            }
            80..90 => self.next,
            90..95 => FAR + choice,
            95 => 0,
            96 => 1 << 48,
            _ => who,
        }
    }

    /// Writes what a request needs into the buffer. Returns its label and its words.
    fn encode(program: &Program<'_, '_>, request: &Request) -> (u64, [u64; 4]) {
        let one = |label, path: &[u8], word| (label, [program.put(path), word, 0, 0]);
        let encode_about = |about: &About| match about {
            About::Path(path) => [program.put(path), 0],
            About::Stream(stream) => [0, *stream],
        };
        match request {
            Request::Describe(protocol) => (protocol << 16, [0; 4]),
            Request::Buffer(protocol) => (protocol << 16 | 1, [0; 4]),
            Request::Open { path, how } => one(OPEN, path, *how),
            Request::List { path, after } => {
                let [path, after] = program.put_both(path, after);
                (LIST, [path, after, 0, 0])
            }
            Request::MakeFolder { path } => one(MAKE_FOLDER, path, 0),
            Request::Remove { path, kind } => one(REMOVE, path, *kind),
            Request::Rename { old, new } => {
                let [old, new] = program.put_both(old, new);
                (RENAME, [old, new, 0, 0])
            }
            Request::LookUp { path } => one(LOOK_UP, path, 0),
            Request::MoveTo { stream, position } => (MOVE_TO, [*stream, *position, 0, 0]),
            Request::AdmitTo {
                program: to,
                top,
                current,
                rights,
            } => {
                let [top, current] = program.put_both(top, current);
                (ADMIT_TO, [*to, top, current, *rights])
            }
            Request::SetFolder { path } => one(SET_FOLDER, path, 0),
            Request::Folder => (FOLDER, [0; 4]),
            Request::Space => (SPACE, [0; 4]),
            Request::Read { stream, most, way } => match way {
                Way::Plain => (READ, [*stream, *most, 0, 0]),
                Way::Now => (READ_NOW, [*stream, *most, 0, 0]),
                Way::At(place) => (READ_AT, [*stream, *most, *place, 0]),
            },
            Request::Write {
                stream,
                count,
                first,
                way,
            } => {
                program.put(&pattern((*count).min(program.room() as u64), *first));
                match way {
                    Way::Plain => (WRITE, [*stream, *count, 0, 0]),
                    Way::Now => (WRITE_NOW, [*stream, *count, 0, 0]),
                    Way::At(place) => (WRITE_AT, [*stream, *count, *place, 0]),
                }
            }
            Request::Seek { stream, by, from } => (SEEK, [*stream, by.cast_unsigned(), *from, 0]),
            Request::SetSize { stream, size } => (SET_SIZE, [*stream, *size, 0, 0]),
            Request::LookAt { about, itself } => {
                let [path, stream] = encode_about(about);
                (LOOK_AT, [path, stream, *itself, 0])
            }
            Request::SetTime {
                about,
                seconds,
                rest,
            } => {
                let [path, stream] = encode_about(about);
                (SET_TIME, [path, stream, *seconds, *rest])
            }
            Request::MakeLink { target, path } => {
                let [target, path] = program.put_both(target, path);
                (MAKE_LINK, [target, path, 0, 0])
            }
            Request::ReadLink { path } => one(READ_LINK, path, 0),
            Request::Entries { path, after } => {
                let [path, after] = program.put_both(path, after);
                (ENTRIES, [path, after, 0, 0])
            }
            Request::SpaceAt { path } => one(SPACE_AT, path, 0),
            Request::Ready { stream, directions } => (READY, [*stream, *directions, 0, 0]),
            Request::Listen => (LISTEN, [0; 4]),
            Request::Close { stream } => (CLOSE, [*stream, 0, 0, 0]),
            Request::Admit { stream, program } => (ADMIT, [*stream, *program, 0, 0]),
            Request::TakeBack { program } => (TAKE_BACK, [*program, 0, 0, 0]),
            Request::Kind { stream } => (KIND, [*stream, 0, 0, 0]),
            Request::Unknown(label) => (*label, [0; 4]),
            Request::Spoiled(request) => {
                let (label, mut words) = Self::encode(program, request);
                words[3] = 1;
                (label, words)
            }
        }
    }

    /// Sends a request and compares the answer. Returns it.
    fn ask(&mut self, index: usize, request: &Request) -> Result<(), Error> {
        let who = self.members[index].program.number;
        // Only these two use all four words.
        if let Request::Spoiled(inner) = request
            && matches!(**inner, Request::AdmitTo { .. } | Request::SetTime { .. })
        {
            return self.ask(index, inner);
        }
        // Few programs forget their buffer.
        let needs_none = matches!(
            request,
            Request::Describe(_) | Request::Buffer(_) | Request::Space | Request::Close { .. }
        );
        let forgets = matches!(request, Request::LookUp { path } if path.len() > 6);
        if !self.model.has_buffer(who) && !needs_none && !forgets {
            self.ask(index, &Request::Buffer(6))?;
        }
        let program = &self.members[index].program;
        let (label, words) = Self::encode(program, request);
        let message = Message {
            label,
            words,
            capability: None,
        };
        let decoded = Either::<protocol::files::Request, streams::Request>::decode(&message);
        self.arrive(index, decoded.is_ok());
        if ON_DISK {
            self.check_space();
        }

        let may_lack_place = self.model.may_lack_place(who);
        let verdict = self.model.judge(who, request);
        let program = &self.members[index].program;
        let answer = program.ask(label, &words);
        if may_lack_place && answer == Err(Error::LimitReached) {
            return outcome(answer);
        }
        assert!(
            verdict.allows(outcome(answer)),
            "{who} gets {answer:?} for {request:?}, but the page says {verdict:?}"
        );
        if let Ok(words) = answer {
            let bytes = match request {
                Request::List { .. }
                | Request::Entries { .. }
                | Request::LookAt { .. }
                | Request::ReadLink { .. }
                | Request::Folder
                | Request::Read { .. } => program.get(words[0]),
                _ => Vec::new(),
            };
            let had_buffer = self.model.has_buffer(who);
            self.model.carry_out(who, request, words, &bytes);
            // The model does not know how many blocks this has needed.
            if ON_DISK {
                self.check_space();
            }
            if !had_buffer && self.model.has_buffer(who) {
                self.members[index].program.map(words[0]);
            }
        }
        outcome(answer)
    }

    /// Lets the model know that a program is about to send something. `is_request` is false for
    /// a message that the loop refuses before the server hears of it.
    fn arrive(&mut self, index: usize, is_request: bool) {
        let program = &self.members[index].program;
        let who = program.number;
        let unsure = self.model.unsure(who);
        // With an admission, a stream can end, and then a file on the disk is freed. The model has
        // to know that before it judges the request. In RAM, it knows without asking.
        let frees_unseen = ON_DISK && !self.model.givers(who).is_empty();
        if self.model.givers(who).is_empty() || (is_request && unsure.is_none() && !frees_unseen) {
            if is_request {
                self.model.arrive(who, None);
            }
            return;
        }
        program.ask(0x5_0000, &[]).unwrap();
        let chosen = unsure.map(|(streams, room)| {
            let mut chosen = streams;
            chosen.retain(|stream| program.uses(*stream));
            assert_eq!(chosen.len(), room);
            chosen
        });
        self.model.arrive(who, chosen);
    }

    /// Starts a new program, whose creator is one of those that run.
    fn begin(&mut self, creator: usize, folders: Option<Folders>) {
        let mut creator = creator % self.members.len();
        if folders.is_some() {
            // Somebody who sees something, or the new program would see nothing either.
            let sees =
                |member: &Member<'_, '_>| !self.model.seen_by(member.program.number).is_empty();
            while !sees(&self.members[creator]) {
                creator = (creator + 1) % self.members.len();
            }
        }
        let creator_number = self.members[creator].program.number;
        let number = self.next;
        self.next += 1;
        self.model.begin(number, Some(creator_number));
        self.members.push(Member {
            program: self.world.new_program(number, creator_number),
            creator: creator_number,
        });
        if let Some((top, current, rights)) = folders {
            let mut request = Request::AdmitTo {
                program: 0,
                top,
                current,
                rights,
            };
            self.choose(creator_number, &mut request);
            if let Request::AdmitTo { program, .. } = &mut request {
                *program = number;
            }
            let _ = self.ask(creator, &request);
        }
    }

    /// Ends a program with all that it has created. Returns how many those are.
    fn end(&mut self, index: usize) -> usize {
        let mut family = vec![self.members[index].program.number];
        let mut next = 0;
        while let Some(creator) = family.get(next).copied() {
            let created = self
                .members
                .iter()
                .filter(|member| member.creator == creator);
            family.extend(created.map(|member| member.program.number));
            next += 1;
        }
        self.members
            .retain(|member| !family.contains(&member.program.number));
        for number in &family {
            self.world.root.end(*number);
            self.model.end(*number);
        }
        self.world.server.signal(1);
        family.len()
    }

    fn step(&mut self, step: Step) {
        let who = |index: usize| index % self.members.len();
        match step {
            Step::Ask(index, mut request) => {
                let mut index = who(index);
                if let Request::MoveTo { stream, .. }
                | Request::Read { stream, .. }
                | Request::Write { stream, .. }
                | Request::Close { stream }
                | Request::Admit { stream, .. }
                | Request::Seek { stream, .. }
                | Request::SetSize { stream, .. }
                | Request::Ready { stream, .. }
                | Request::LookAt {
                    about: About::Stream(stream),
                    ..
                }
                | Request::SetTime {
                    about: About::Stream(stream),
                    ..
                }
                | Request::Kind { stream } = request
                    && stream < 85
                {
                    // Somebody who has streams, if there is such a program.
                    let has_some = |place: &usize| {
                        let number = self.members[place % self.members.len()].program.number;
                        !self.model.streams_of(number).is_empty()
                    };
                    let mut places = index..index + self.members.len();
                    match places.find(has_some) {
                        Some(place) => index = who(place),
                        None => {
                            let path = Text(vec![IN_FOLDER, index as u8, b'a']);
                            let how = FOR_READING | FOR_WRITING | MAKE;
                            request = Request::Open { path, how };
                        }
                    }
                }
                let number = self.members[index].program.number;
                self.choose(number, &mut request);
                let answer = self.ask(index, &request);
                if let Request::Write { stream, way, .. } = request
                    && !matches!(way, Way::At(_))
                    && answer.is_ok()
                {
                    // The page leaves open whether a write at the end moves the position.
                    let position = 3;
                    let request = Request::MoveTo { stream, position };
                    if self.model.is_open_at_the_end(stream) {
                        assert_eq!(self.ask(index, &request), Ok(()));
                    }
                }
            }
            Step::OpenMany(index, which, closed) => {
                let index = who(index);
                let mut path = Text(vec![IS_FILE, which]);
                self.choose_path(self.members[index].program.number, &mut path);
                let how = FOR_READING;
                let request = Request::Open { path, how };
                while self.ask(index, &request).is_ok() {}
                let streams = self.model.streams_of(self.members[index].program.number);
                for stream in streams.into_iter().take(closed) {
                    assert_eq!(self.ask(index, &Request::Close { stream }), Ok(()));
                }
            }
            Step::AdmitToAll(index) => {
                // Somebody who has created another one. `init` always has.
                let has_created = |creator: u64| {
                    let mut members = self.members.iter();
                    let created = members.find(|member| member.creator == creator);
                    created.map(|member| member.program.number)
                };
                let mut index = who(index);
                while has_created(self.members[index].program.number).is_none() {
                    index = (index + 1) % self.members.len();
                }
                let by = self.members[index].program.number;
                let program = has_created(by).unwrap();
                for stream in self.model.streams_of(by) {
                    let _ = self.ask(index, &Request::Admit { stream, program });
                }
            }
            Step::AdmitMany(index, stream) => {
                let index = who(index);
                let stream = self.choose_stream(self.members[index].program.number, stream);
                for program in FAR..FAR + 270 {
                    if self
                        .ask(index, &Request::Admit { stream, program })
                        .is_err()
                    {
                        break;
                    }
                }
            }
            Step::Replace(index, creator, folders) => {
                let index = who(index);
                // If `init` ends, all others end too.
                if index > 0 {
                    for number in 0..self.end(index) {
                        self.begin(creator + number, folders.clone());
                    }
                }
            }
            Step::Tick(seconds, billionths) => {
                let now = (self.model.now.0 + seconds, billionths);
                self.model.now = now;
                self.world.clock.set_exactly(now.0, now.1);
            }
        }
        self.check_space();
    }

    /// Lets `init` go through the whole tree, and read all files.
    fn check_tree(&mut self) {
        let _ = self.ask(0, &Request::Buffer(6));
        for (path, kind) in self.model.tree() {
            let path = if path.is_empty() { "/".into() } else { path };
            let path = Text::new(path);
            let about = About::Path(path.clone());
            assert_eq!(self.ask(0, &Request::LookAt { about, itself: 1 }), Ok(()));
            assert_eq!(
                self.ask(
                    0,
                    &Request::SpaceAt {
                        path: Text::new("/")
                    }
                ),
                Ok(())
            );
            if kind == LINK {
                assert_eq!(self.ask(0, &Request::ReadLink { path }), Ok(()));
                continue;
            }
            assert_eq!(self.ask(0, &Request::LookUp { path: path.clone() }), Ok(()));
            assert_eq!(
                self.ask(0, &Request::SpaceAt { path: path.clone() }),
                Ok(())
            );
            if kind == FOLDER_KIND {
                // The folders are small, so all of it comes at once or the rest at the end.
                for after in ["", "b"] {
                    let (path, after) = (path.clone(), Text::new(after));
                    let entries = Request::Entries {
                        path: path.clone(),
                        after: after.clone(),
                    };
                    assert_eq!(self.ask(0, &entries), Ok(()));
                    assert_eq!(self.ask(0, &Request::List { path, after }), Ok(()));
                }
                continue;
            }
            let own = self.model.streams_of(1);
            if own.len() == MAX_STREAMS {
                assert_eq!(self.ask(0, &Request::Close { stream: own[0] }), Ok(()));
            }
            let before = self.model.streams_of(1);
            let how = FOR_READING;
            assert_eq!(self.ask(0, &Request::Open { path, how }), Ok(()));
            let mut streams = self.model.streams_of(1);
            streams.retain(|stream| !before.contains(stream));
            let stream = streams[0];
            let most = self.members[0].program.room() as u64;
            let way = Way::Plain;
            let read = Request::Read { stream, most, way };
            while !self.model.is_at_the_end(stream) {
                assert_eq!(self.ask(0, &read), Ok(()));
            }
            assert_eq!(self.ask(0, &read), Ok(()));
            assert_eq!(self.ask(0, &Request::Close { stream }), Ok(()));
        }
        self.check_space();
    }

    /// Ends all programs but `init`, and closes its streams. Nothing may be left of them.
    fn check_the_end(&mut self) {
        while self.members.len() > 1 {
            self.end(1);
            self.check_space();
        }
        for program in self.model.guests_of(1) {
            assert_eq!(self.ask(0, &Request::TakeBack { program }), Ok(()));
        }
        for stream in self.model.streams_of(1) {
            assert_eq!(self.ask(0, &Request::Close { stream }), Ok(()));
        }
        assert_eq!(self.model.streams(), Vec::<u64>::new());
        self.check_tree();
    }
}

/// Carries out the steps with the server and with the model.
fn compare(
    (limit, tmp): (u64, u64),
    has_usr: bool,
    strangers: u64,
    begins: Vec<(usize, Option<Folders>)>,
    steps: Vec<Step>,
) {
    let root = StandIn::root();
    // `/bin` and `/usr` have no limit of their own, so the server needs enough memory.
    let memory = Limit::new(90_000).unwrap();
    root.server()
        .set_limit(ProgramNumber::new(SERVER).unwrap(), memory);
    let world = World::with_tmp(&root, limit, Some(tmp), place::files(limit));
    for number in 0..strangers {
        let stranger = world.new_program(STRANGERS + number, 1);
        let pages = if number < 16 { 64 } else { 16 };
        assert_eq!(stranger.ask(0x6_0001, &[]).unwrap()[1], pages);
    }
    let mut runner = Runner::new(&world, limit, tmp);
    runner.model.strangers = strangers as usize;
    if has_usr {
        // As `init` does if the image has files of Unix programs.
        let path = Text::new("/usr");
        assert_eq!(runner.ask(0, &Request::MakeFolder { path }), Ok(()));
    }
    for (creator, folders) in begins {
        runner.begin(creator, folders);
    }
    for step in steps {
        runner.step(step);
    }
    runner.check_tree();
    runner.check_the_end();
    place::check();
    drop(runner);
    drop(world);
    root.server().give_memory_back();
}

proptest! {
    #![proptest_config(ProptestConfig {
        cases: 300,
        failure_persistence: None,
        max_shrink_iters: 2_000,
        ..ProptestConfig::default()
    })]

    #[test]
    fn it_behaves_like_a_list_of_paths(
        limit in prop_oneof![9 => 4..25_u64, 1 => Just(400_u64)],
        tmp in prop_oneof![9 => 2..12_u64, 1 => Just(400_u64)],
        has_usr in any::<bool>(),
        strangers in prop_oneof![10 => Just(0), 9 => 12..=16_u64, 1 => Just(64)],
        begins in vec((0..=OTHERS, prop::option::weighted(0.95, folders())), OTHERS),
        steps in vec(step(), 0..300),
    ) {
        compare((limit, tmp), has_usr, strangers, begins, steps);
    }
}
