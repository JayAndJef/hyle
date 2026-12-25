//! The program: reads keys, prints to the terminal, and carries out what the [`Session`] orders.

use alloc::format;
use alloc::string::String;

use abi::SlotName;
use protocol::files::SERVICE;
use protocol::streams::Kind;
use protocol::terminal::{Size, Way};
use protocol::{Error, Failure, Name};
use runtime::command::Command;
use runtime::files::Files;
use runtime::root::RootCalls;
use runtime::streams::Stream;
use runtime::terminal::Terminal;

use crate::session::{Order, Session, visible};
use crate::store::{load, reach, reason, save};
use crate::text::Text;
use crate::view::View;

/// Waits for the terminal.
pub trait Signals {
    /// Waits until the terminal has signalled at the Notification. It may return too early.
    ///
    /// # Errors
    /// If that is not possible any more.
    fn wait(&mut self) -> Result<(), Failure>;
}

/// What the program has got, once everything has been checked.
struct Program<'a, C> {
    /// The terminal that sends the keys.
    keys: Terminal<'a, C>,
    /// Where the picture goes.
    out: Stream<'a, C>,
    /// The file server.
    files: Files<'a, C>,
    /// How many characters the screen has.
    size: Size,
    /// The path of the file as somebody has typed it, and one that is short enough for requests.
    path: Option<(String, String)>,
}

/// Runs the editor, and returns the result of the program: 1 if it could not begin, or if the
/// terminal does not answer any more. The terminal signals at `notification`.
pub fn edit<'w, C: RootCalls>(
    command: &Command<C>,
    words: impl Iterator<Item = &'w str>,
    notification: SlotName,
    signals: &mut impl Signals,
) -> u64 {
    match run(command, words, notification, signals) {
        Ok(()) => 0,
        Err(message) => {
            let mut out = command.stderr();
            out.add(format!("edit: {}\n", visible(&message)).as_bytes());
            // If this fails too, nobody is left who could be told.
            let _ = out.finish();
            1
        }
    }
}

/// Does that, and returns the message about what has failed.
fn run<'w, C: RootCalls>(
    command: &Command<C>,
    words: impl Iterator<Item = &'w str>,
    notification: SlotName,
    signals: &mut impl Signals,
) -> Result<(), String> {
    let path = read_words(words)?;
    let (keys, out) = terminal(command)?;
    let fails = |failure| format!("the terminal: {}", reason(failure));
    let size = Terminal::new(out.0).size().map_err(fails)?;
    let service = Name::new(SERVICE).ok_or("files: no valid name")?;
    let files = command.link(service).map(Files::new);
    let files = files.map_err(|failure| format!("files: {}", reason(failure)))?;
    let mut program = Program {
        keys,
        out: out.1,
        files,
        size,
        path: None,
    };
    let session = program.open(path)?;

    // Until here, the terminal is as before, so that a message stays on the screen.
    keys.listen(notification).map_err(fails)?;
    keys.set_way(Way::Keys).map_err(fails)?;
    let result = program.work(session, signals);
    let mut end = String::new();
    View::end(&mut end);
    // First the screen: the terminal shows keys that nobody has fetched as soon as it reads by
    // lines. Both happen, also after an error.
    let left = out.1.write(end.as_bytes());
    let lines = keys.set_way(Way::Lines);
    result.and(left).and(lines).map_err(fails)
}

/// Returns the path of the file, if there is one.
fn read_words<'w>(words: impl Iterator<Item = &'w str>) -> Result<Option<&'w str>, String> {
    let mut path = None;
    let mut are_over = false;
    for word in words.skip(1) {
        // A `-` alone is no option.
        if !are_over && word.len() > 1 && word.starts_with('-') {
            if word != "--" {
                return Err(format!("{word}: there is no such option"));
            }
            are_over = true;
        } else if path.replace(word).is_some() {
            return Err(format!("{word}: only one file can be open"));
        }
    }
    Ok(path)
}

/// The link and the stream for the picture.
type Out<'a, C> = (&'a runtime::links::Link<C>, Stream<'a, C>);

/// Returns the terminal behind `stdin` and `stdout`.
fn terminal<C: RootCalls>(command: &Command<C>) -> Result<(Terminal<'_, C>, Out<'_, C>), String> {
    let streams = command.streams();
    let find = |stream: Option<protocol::start_page::Stream>| {
        let link = command.link(stream?.service).ok()?;
        let stream = Stream::new(link, stream?.number.get());
        matches!(stream.kind(), Ok((Kind::Terminal, _))).then_some((link, stream))
    };
    match (find(streams.stdin), find(streams.stdout)) {
        (Some((keys, _)), Some(out)) => Ok((Terminal::new(keys), out)),
        _ => Err("stdin and stdout must be a terminal".into()),
    }
}

impl<C: RootCalls> Program<'_, C> {
    /// Reads the file, if there is a path.
    fn open(&mut self, path: Option<&str>) -> Result<Session, String> {
        let Some(path) = path else {
            return Ok(Session::new(Text::default(), None, None, self.size));
        };
        let reached = reach(self.files, path);
        let text = reached
            .map_err(reason)
            .and_then(|reached| Ok((load(self.files, &reached)?, reached)));
        let (loaded, reached) = text.map_err(|reason| format!("{path}: {reason}"))?;
        self.path = Some((path.into(), reached));
        let (text, known) = match loaded {
            Some((text, found)) => (text, Some(found)),
            None => (Text::default(), None),
        };
        Ok(Session::new(text, Some(path.into()), known, self.size))
    }

    /// Reads keys and shows the text until somebody ends the editor.
    fn work(&self, mut session: Session, signals: &mut impl Signals) -> Result<(), Failure> {
        let mut out = String::new();
        let mut view = View::begin(self.size, &mut out);
        loop {
            view.show(&session.picture(), &mut out);
            if !out.is_empty() {
                self.out.write(out.as_bytes())?;
                out.clear();
            }
            signals.wait()?;
            // First all keys that are there. So a long text that somebody has typed ahead is
            // drawn once.
            while let Some(key) = self.keys.next_key()? {
                let mut order = session.key(key);
                while let Some(now) = order {
                    let save = match now {
                        Order::End => return Ok(()),
                        Order::Save(save) => save,
                    };
                    order = session.saved(self.save(&session, &save));
                }
            }
        }
    }

    /// Stores the text.
    fn save(&self, session: &Session, order: &crate::session::Save) -> crate::session::Saved {
        let path = match &self.path {
            Some((typed, reached)) if *typed == order.path => reached,
            _ => &order.path,
        };
        save(self.files, session.editor().text(), order, path)
    }
}

/// What a program for locOS waits with.
impl<F: FnMut() -> Result<(), Error>> Signals for F {
    fn wait(&mut self) -> Result<(), Failure> {
        self().map_err(Failure::from)
    }
}
