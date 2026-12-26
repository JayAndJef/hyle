//! The language: takes a line apart into pipelines of commands, or refuses it.
//!
//! **Every line that is accepted does the same in bash.** Whatever else has a meaning in bash is
//! refused. If in doubt, refuse: a message is better than a surprise.
//!
//! Nothing here knows the system. Replacing `~`, `$?` and `*` comes later, right before each
//! command runs, in [`replace`](mod@crate::replace).

use alloc::string::String;
use alloc::vec::Vec;
use core::fmt;
use core::str::Chars;

use crate::allow::{self, Permissions};
use crate::names::{ALLOW, KEYWORDS, belongs_to_bash, runs_only_alone};

/// The most bytes in a line.
pub const MAX_LINE: usize = 4_096;

/// The most commands in a pipeline. So all four shells together have no more programs than can
/// wait at the server for pipes.
pub const MAX_COMMANDS: usize = 7;

/// A part of a word.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Piece {
    /// Text as it is. Quotes and `\` are gone.
    Text(String),
    /// A `*` without quotes.
    Star,
    /// `$?`.
    LastResult,
    /// A `~` at the start.
    Home,
}

/// A word before anything in it is replaced. Without pieces, it is the empty word `""`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Word {
    /// Its parts. Two texts never follow each other.
    pub pieces: Vec<Piece>,
}

impl Word {
    /// Adds a character that stands for itself.
    fn add(&mut self, character: char) {
        if let Some(Piece::Text(text)) = self.pieces.last_mut() {
            text.push(character);
        } else {
            self.pieces.push(Piece::Text(character.into()));
        }
    }

    /// Returns the word if nothing in it has to be replaced.
    #[must_use]
    pub fn text(&self) -> Option<&str> {
        match self.pieces.as_slice() {
            [] => Some(""),
            [Piece::Text(text)] => Some(text),
            _ => None,
        }
    }

    /// Returns whether a `*` is in it.
    #[must_use]
    pub fn has_star(&self) -> bool {
        self.pieces.contains(&Piece::Star)
    }
}

/// A stream to which a program prints.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Output {
    /// `stdout`.
    Stdout,
    /// `stderr`.
    Stderr,
}

/// What a redirection does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RedirectionKind {
    /// `<`: `stdin` comes from the file.
    Read,
    /// `>` or `2>`: the stream goes into the file, which is made or emptied.
    Replace(Output),
    /// `>>` or `2>>`: the stream goes to the end of the file.
    Append(Output),
}

/// A redirection.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Redirection {
    /// What it does.
    pub kind: RedirectionKind,
    /// The path of the file. It has no `*`.
    pub name: Word,
}

/// A command.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Command {
    /// What `allow` lets it do with the network.
    pub permissions: Permissions,
    /// Its words, at least one. `allow` and the permissions are not among them.
    pub words: Vec<Word>,
    /// Its redirections, from left to right.
    pub redirections: Vec<Redirection>,
}

/// When a pipeline runs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Condition {
    /// In any case: it is the first one, or a `;` stands before it.
    Always,
    /// Only if the last result is 0, because `&&` stands before it.
    Success,
    /// Only if the last result is not 0, because `||` stands before it.
    Failure,
}

impl Condition {
    /// Returns whether the pipeline runs after this result.
    #[must_use]
    pub const fn fits(self, last_result: u8) -> bool {
        match self {
            Self::Always => true,
            Self::Success => last_result == 0,
            Self::Failure => last_result != 0,
        }
    }
}

/// Commands with `|` between them, which run at the same time.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Pipeline {
    /// When it runs.
    pub condition: Condition,
    /// Its commands, from 1 to [`MAX_COMMANDS`].
    pub commands: Vec<Command>,
}

/// Why a line was refused. Each message says what this shell does not have.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Refusal {
    /// It has more than [`MAX_LINE`] bytes.
    TooLong,
    /// It has a control character other than Tab. Bash removes some of them, such as the
    /// character 1 in `"`, and the end of a line would begin a new one.
    WrongCharacter,
    /// `|&`.
    PipeForBoth,
    /// A pipeline has more than [`MAX_COMMANDS`] commands.
    TooManyCommands,
    /// A command in a pipeline is built into the shell, and is not `echo`.
    OnlyAlone(String),
    /// `&`.
    Background,
    /// `(`, `)`, `{` or `}`.
    Group(char),
    /// `$` without `?` behind it.
    Dollar,
    /// `` ` ``.
    Backquote,
    /// `!`.
    Exclamation,
    /// `?`, `[` or `]`.
    Pattern(char),
    /// `1>`, `2<`, `>&`, `&>`, `<<`, `<>`, `>|` and the like.
    OtherRedirection,
    /// A `*` in the name of a redirection.
    StarInRedirection,
    /// There is no name behind a redirection.
    NoName,
    /// There are redirections, but no command.
    OnlyRedirections,
    /// `~` where bash would look for the folder of a user, or replace it in some words only.
    Tilde,
    /// `^` or `%` at the start of a command.
    FirstCharacter(char),
    /// `NAME=value` or `NAME+=value` before a command.
    Assignment,
    /// The first word belongs to the language of bash.
    Keyword(String),
    /// The first word is a command that is built into bash only.
    OnlyInBash(String),
    /// A command that is built into the shell gets an option that only bash has.
    Option(&'static str),
    /// Nothing stands behind `allow`.
    NoPermissions,
    /// Something behind `allow` is not `network` or `listen`.
    WrongPermission,
    /// The same permission stands twice behind `allow`.
    PermissionTwice(&'static str),
    /// There is no command behind the permissions.
    NothingAllowed,
    /// The command behind the permissions is built into the shell, and is not `echo`.
    OnlyPrograms(String),
    /// A `*` has become `allow`.
    AllowFromStar,
    /// A quote is not closed.
    OpenQuote(char),
    /// `\` is the last character.
    LastBackslash,
    /// This is the last thing in the line: `&&`, `||` or `|`.
    LastOperator(&'static str),
    /// There is no command where one must be.
    NoCommand,
}

impl fmt::Display for Refusal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let text = match self {
            Self::TooLong => "the line is too long",
            Self::WrongCharacter => "control characters are not supported",
            Self::PipeForBoth => "|& is not supported",
            Self::TooManyCommands => {
                return write!(f, "a pipeline can have at most {MAX_COMMANDS} commands");
            }
            Self::OnlyAlone(name) => {
                return write!(
                    f,
                    "{name} is built into the shell, and cannot be in a pipeline"
                );
            }
            Self::Background => "programs in the background are not supported",
            Self::Group(character) => {
                return write!(
                    f,
                    "groups are not supported. Write \\{character} for the character"
                );
            }
            Self::Dollar => "only $? is supported. Write \\$ for the character",
            Self::Backquote => "commands in ` are not supported. Write \\` for the character",
            Self::Exclamation => "! is not supported. Write '!' for the character",
            Self::Pattern(character) => {
                return write!(
                    f,
                    "of the patterns, only * is supported. Write \\{character} for the character"
                );
            }
            Self::OtherRedirection => {
                "of the redirections, only <, >, >>, 2> and 2>> are supported"
            }
            Self::StarInRedirection => "a redirection cannot have a * in its name",
            Self::NoName => "a redirection needs the name of a file",
            Self::OnlyRedirections => "a redirection needs a command",
            Self::Tilde => "~ is supported only alone and before a /. Write \\~ for the character",
            Self::FirstCharacter(character) => {
                return write!(f, "a command cannot start with {character}");
            }
            Self::Assignment => "variables are not supported",
            Self::Keyword(word) => {
                return write!(
                    f,
                    "{word} belongs to the language of bash, and is not supported"
                );
            }
            Self::OnlyInBash(word) => {
                return write!(
                    f,
                    "{word} is a command of bash that this shell does not have"
                );
            }
            Self::Option("echo") => "of the options of echo, only -n is supported",
            Self::Option(name) => return write!(f, "{name} has no options here"),
            Self::NoPermissions => "allow needs permissions, as in allow network ./program",
            Self::WrongPermission => "allow knows only network, listen, and network,listen",
            Self::PermissionTwice(name) => return write!(f, "allow has {name} twice"),
            Self::NothingAllowed => "allow needs a command after the permissions",
            Self::OnlyPrograms(name) => {
                return write!(
                    f,
                    "{name} is built into the shell, and allow works only for programs"
                );
            }
            Self::AllowFromStar => return write!(f, "{ALLOW} must stand in the line itself"),
            Self::OpenQuote(quote) => return write!(f, "there is no second {quote}"),
            Self::LastBackslash => "there is nothing after the \\ at the end",
            Self::LastOperator(operator) => {
                return write!(f, "there is no command after the {operator} at the end");
            }
            Self::NoCommand => "a command is missing",
        };
        f.write_str(text)
    }
}

/// Takes a line apart. An empty line and a comment have no pipelines.
///
/// # Errors
/// Says what in the line this shell does not have. Nothing of the line may run then.
///
/// # Examples
/// ```
/// use shell::language::{Condition, Piece, Refusal, parse};
///
/// let pipelines = parse(r#"echo 'a b' > "c" && ls *.txt | wc"#).unwrap();
/// let [echo] = pipelines[0].commands.as_slice() else { panic!() };
/// assert_eq!(echo.words[1].text(), Some("a b"));
/// assert_eq!(echo.redirections[0].name.text(), Some("c"));
///
/// assert_eq!(pipelines[1].condition, Condition::Success);
/// let [ls, wc] = pipelines[1].commands.as_slice() else { panic!() };
/// assert_eq!(ls.words[1].pieces, [Piece::Star, Piece::Text(".txt".into())]);
/// assert_eq!(wc.words[0].text(), Some("wc"));
///
/// assert_eq!(parse("echo hi |"), Err(Refusal::LastOperator("|")));
/// ```
pub fn parse(line: &str) -> Result<Vec<Pipeline>, Refusal> {
    if line.len() > MAX_LINE {
        return Err(Refusal::TooLong);
    }
    if line.contains(|one: char| one.is_ascii_control() && one != '\t') {
        return Err(Refusal::WrongCharacter);
    }
    Parser::new(line).line()
}

/// The word that ends where the cursor is.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WordAtEnd {
    /// The byte of the line at which it starts.
    pub start: usize,
    /// Whether it is the name of a command.
    pub is_command: bool,
    /// What it is so far. A quote may still be open.
    pub word: Word,
}

/// Returns the word at the end of the first part of a line, for completing it. It is empty after
/// a space. Returns `None` if this part has something that is refused, or ends in a comment.
///
/// # Examples
/// ```
/// use shell::language::word_at_end;
///
/// let found = word_at_end("cat a; ls 'my fi").unwrap();
/// assert_eq!((found.start, found.is_command), (10, false));
/// assert_eq!(found.word.text(), Some("my fi"));
/// assert!(word_at_end("cat a;").unwrap().is_command);
/// ```
#[must_use]
pub fn word_at_end(line: &str) -> Option<WordAtEnd> {
    let mut parser = Parser::new(line);
    parser.is_unfinished = true;
    let result = parser.line();
    if parser.last.is_some() {
        return parser.last;
    }
    let can_follow = matches!(
        result,
        Ok(_)
            | Err(Refusal::LastOperator(_)
                | Refusal::NoName
                | Refusal::OnlyRedirections
                | Refusal::NothingAllowed)
    );
    let is_at_end = parser.rest.as_str().is_empty() && !parser.has_comment;
    (can_follow && is_at_end).then(|| WordAtEnd {
        start: line.len(),
        is_command: parser.expects_command,
        word: Word::default(),
    })
}

/// What follows a command.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Separator {
    /// Nothing.
    End,
    /// `;`.
    Semicolon,
    /// `&&`.
    And,
    /// `||`.
    Or,
    /// `|`.
    Pipe,
}

/// A word, and what of it stands there without quotes.
struct Written {
    /// The word.
    word: Word,
    /// Its characters up to the first one that is in quotes, behind a `\`, or replaced later.
    bare: String,
    /// Whether that is the whole word.
    is_bare: bool,
    /// Whether it has only digits, and a `<` or `>` follows directly. Then it is the number of a
    /// stream in bash.
    is_stream: bool,
}

impl Written {
    /// Checks that bash would also take it for the name of a command to run.
    ///
    /// # Errors
    /// Those of the rows about the start of a command in the table on the page.
    fn check_first(&self) -> Result<(), Refusal> {
        if self.is_bare && KEYWORDS.contains(&self.bare.as_str()) {
            return Err(Refusal::Keyword(self.bare.clone()));
        }
        if self.bare.starts_with('^') {
            return Err(Refusal::FirstCharacter('^'));
        }
        if let Some((name, _)) = self.bare.split_once('=') {
            let name = name.strip_suffix('+').unwrap_or(name);
            let is_name = name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
                && name.starts_with(|c: char| !c.is_ascii_digit());
            if is_name {
                return Err(Refusal::Assignment);
            }
        }
        // Bash looks at the job `%1` also if the `%` is in quotes.
        if let Some(Piece::Text(text)) = self.word.pieces.first()
            && text.starts_with('%')
        {
            return Err(Refusal::FirstCharacter('%'));
        }
        match self.word.text() {
            Some(name) if belongs_to_bash(name) => Err(Refusal::OnlyInBash(name.into())),
            _ => Ok(()),
        }
    }
}

/// Checks the options of a command that is built into the shell, as far as they stand in the
/// line. The command checks them again, because a `*` can become an option too.
///
/// # Errors
/// [`Refusal::Option`] if there is one that only bash has.
fn check_options(words: &[Word]) -> Result<(), Refusal> {
    let mut words = words.iter().map(Word::text);
    let is_wrong = |word: Option<&str>| word.is_some_and(|word| word.starts_with('-'));
    match words.next().flatten() {
        Some("echo") => {
            let mut options = words.map_while(|word| word.filter(|word| is_echo_option(word)));
            if options.any(|word| word.contains(['e', 'E'])) {
                return Err(Refusal::Option("echo"));
            }
        }
        Some("cd") if words.any(|word| word != Some("-") && is_wrong(word)) => {
            return Err(Refusal::Option("cd"));
        }
        Some("pwd") if words.any(is_wrong) => return Err(Refusal::Option("pwd")),
        Some("exit") => {
            let is_number = |word: &str| word.parse::<i64>().is_ok();
            if words.any(|word| is_wrong(word) && !word.is_some_and(is_number)) {
                return Err(Refusal::Option("exit"));
            }
        }
        _ => {}
    }
    Ok(())
}

/// Checks what holds for a pipeline as a whole. A `*` can become the name of a command that is
/// built in, so this is checked again when the pipeline runs.
///
/// # Errors
/// - [`Refusal::TooManyCommands`].
/// - [`Refusal::OnlyAlone`] if there are several commands, and one can only run alone.
fn check_pipeline(commands: &[Command]) -> Result<(), Refusal> {
    if commands.len() > MAX_COMMANDS {
        return Err(Refusal::TooManyCommands);
    }
    if commands.len() > 1 {
        let mut names = commands
            .iter()
            .filter_map(|command| command.words.first()?.text());
        if let Some(name) = names.find(|name| runs_only_alone(name)) {
            return Err(Refusal::OnlyAlone(name.into()));
        }
    }
    Ok(())
}

/// Returns whether `echo` of bash takes this word for an option.
pub(crate) fn is_echo_option(word: &str) -> bool {
    word.strip_prefix('-').is_some_and(|letters| {
        !letters.is_empty() && letters.chars().all(|one| matches!(one, 'n' | 'e' | 'E'))
    })
}

/// Goes through a line from left to right.
struct Parser<'a> {
    /// The whole line.
    line: &'a str,
    /// What has not been read yet.
    rest: Chars<'a>,
    /// The character that was read last.
    before: Option<char>,
    /// Whether a comment has started.
    has_comment: bool,
    /// Whether the next word is the name of a command.
    expects_command: bool,
    /// Whether this is only the first part of a line, so that a quote may be open.
    is_unfinished: bool,
    /// The word after which nothing follows.
    last: Option<WordAtEnd>,
}

impl<'a> Parser<'a> {
    /// Starts at the start.
    fn new(line: &'a str) -> Self {
        Self {
            line,
            rest: line.chars(),
            before: None,
            has_comment: false,
            expects_command: true,
            is_unfinished: false,
            last: None,
        }
    }

    /// Returns the next character without reading it.
    fn peek(&self) -> Option<char> {
        self.rest.clone().next()
    }

    /// Returns the one after it.
    fn peek_second(&self) -> Option<char> {
        self.rest.clone().nth(1)
    }

    /// Reads a character.
    fn next(&mut self) -> Option<char> {
        let next = self.rest.next();
        self.before = next.or(self.before);
        next
    }

    /// Reads spaces, and a comment if one follows.
    fn skip(&mut self) {
        while let Some(' ' | '\t') = self.peek() {
            self.next();
        }
        if self.peek() == Some('#') {
            self.has_comment = true;
            self.rest = "".chars();
        }
    }

    /// Reads all pipelines.
    fn line(&mut self) -> Result<Vec<Pipeline>, Refusal> {
        let mut pipelines = Vec::new();
        // The pipeline that is not finished yet.
        let mut condition = Condition::Always;
        let mut commands = Vec::new();
        let mut before = Separator::Semicolon;
        loop {
            self.expects_command = true;
            let command = self.command()?;
            let after = self.separator();
            match (command, after, before) {
                (Some(command), ..) => commands.push(command),
                (None, Separator::End, Separator::Semicolon | Separator::End) => {
                    return Ok(pipelines);
                }
                (None, Separator::End, Separator::And) => {
                    return Err(Refusal::LastOperator("&&"));
                }
                (None, Separator::End, Separator::Or) => {
                    return Err(Refusal::LastOperator("||"));
                }
                (None, Separator::End, Separator::Pipe) => {
                    return Err(Refusal::LastOperator("|"));
                }
                (None, ..) => return Err(Refusal::NoCommand),
            }
            let next = match after {
                Separator::Pipe => None,
                Separator::End | Separator::Semicolon => Some(Condition::Always),
                Separator::And => Some(Condition::Success),
                Separator::Or => Some(Condition::Failure),
            };
            if let Some(next) = next {
                check_pipeline(&commands)?;
                pipelines.push(Pipeline {
                    condition,
                    commands: core::mem::take(&mut commands),
                });
                condition = next;
            }
            if after == Separator::End {
                return Ok(pipelines);
            }
            before = after;
        }
    }

    /// Reads what [`command`](Self::command) has stopped at.
    fn separator(&mut self) -> Separator {
        match (self.next(), self.peek()) {
            (None, _) => Separator::End,
            (Some(';'), _) => Separator::Semicolon,
            (Some('|'), Some('|')) => {
                self.next();
                Separator::Or
            }
            (Some('|'), _) => Separator::Pipe,
            (Some(_), _) => {
                // `command` stops at a `&` only if there are two.
                self.next();
                Separator::And
            }
        }
    }

    /// Reads one command up to a `;`, `&&`, `||`, `|` or the end. Returns `None` if there is
    /// nothing.
    fn command(&mut self) -> Result<Option<Command>, Refusal> {
        let mut command = Command::default();
        loop {
            self.skip();
            match self.peek() {
                None | Some(';') => break,
                Some('&') => match self.peek_second() {
                    Some('&') => break,
                    Some('>') => return Err(Refusal::OtherRedirection),
                    _ => return Err(Refusal::Background),
                },
                Some('|') => match self.peek_second() {
                    Some('&') => return Err(Refusal::PipeForBoth),
                    _ => break,
                },
                Some(bracket @ ('(' | ')')) => return Err(Refusal::Group(bracket)),
                Some('<' | '>') => self.redirection(Output::Stdout, &mut command)?,
                Some(_) => {
                    let word = self.word()?;
                    if word.is_stream {
                        if word.bare != "2" || self.peek() != Some('>') {
                            return Err(Refusal::OtherRedirection);
                        }
                        self.redirection(Output::Stderr, &mut command)?;
                        continue;
                    }
                    if allow::expect_name(&command.words) {
                        word.check_first()?;
                    }
                    command.words.push(word.word);
                    self.expects_command = allow::expect_name(&command.words);
                }
            }
        }
        command.permissions = allow::take(&mut command.words)?;
        check_options(&command.words)?;
        match (command.words.is_empty(), command.redirections.is_empty()) {
            (false, _) => Ok(Some(command)),
            (true, true) => Ok(None),
            (true, false) => Err(Refusal::OnlyRedirections),
        }
    }

    /// Reads `<`, `>` or `>>`, and the name behind it, and adds this to a command. `output` is
    /// the stream for the last two.
    fn redirection(&mut self, output: Output, command: &mut Command) -> Result<(), Refusal> {
        self.expects_command = false;
        let kind = match (self.next(), self.peek()) {
            (Some('<'), Some('<' | '>' | '&')) | (_, Some('&' | '|')) => {
                return Err(Refusal::OtherRedirection);
            }
            (Some('<'), _) => RedirectionKind::Read,
            (_, Some('>')) => {
                self.next();
                if matches!(self.peek(), Some('&' | '|')) {
                    return Err(Refusal::OtherRedirection);
                }
                RedirectionKind::Append(output)
            }
            _ => RedirectionKind::Replace(output),
        };
        self.skip();
        match self.peek() {
            None | Some(';' | '&' | '|' | '<' | '>') => return Err(Refusal::NoName),
            Some(bracket @ ('(' | ')')) => return Err(Refusal::Group(bracket)),
            Some(_) => {}
        }
        let name = self.word()?;
        if name.is_stream {
            // Here, bash does not even accept a 2.
            return Err(Refusal::OtherRedirection);
        }
        if name.word.has_star() {
            return Err(Refusal::StarInRedirection);
        }
        let name = name.word;
        command.redirections.push(Redirection { kind, name });
        self.expects_command = allow::expect_name(&command.words);
        Ok(())
    }

    /// Reads a word. There is one, because the next character is no space and nothing that ends
    /// a word.
    fn word(&mut self) -> Result<Written, Refusal> {
        let start = self.line.len().saturating_sub(self.rest.as_str().len());
        let mut word = Word::default();
        let mut bare = String::new();
        let mut is_bare = true;
        let mut is_first = true;
        while let Some(next) = self.peek() {
            if is_end(next) {
                break;
            }
            let before = self.before;
            self.next();
            match next {
                '\'' => self.single_quotes(&mut word)?,
                '"' => self.double_quotes(&mut word)?,
                '\\' => word.add(self.next().ok_or(Refusal::LastBackslash)?),
                '$' => self.dollar(&mut word)?,
                '*' => word.pieces.push(Piece::Star),
                '~' if is_first => {
                    if self.peek().is_some_and(|next| next != '/' && !is_end(next)) {
                        return Err(Refusal::Tilde);
                    }
                    word.pieces.push(Piece::Home);
                }
                '~' if matches!(before, Some('=' | ':')) => return Err(Refusal::Tilde),
                '`' => return Err(Refusal::Backquote),
                '!' => return Err(Refusal::Exclamation),
                '?' | '[' | ']' => return Err(Refusal::Pattern(next)),
                '{' | '}' => return Err(Refusal::Group(next)),
                _ => word.add(next),
            }
            is_first = false;
            is_bare &= !matches!(next, '\'' | '"' | '\\' | '$' | '*');
            if is_bare {
                bare.push(next);
            }
        }
        let is_number = is_bare && bare.bytes().all(|byte| byte.is_ascii_digit());
        if self.is_unfinished && self.peek().is_none() {
            self.last = Some(WordAtEnd {
                start,
                is_command: self.expects_command,
                word: word.clone(),
            });
        }
        Ok(Written {
            word,
            bare,
            is_bare,
            is_stream: is_number && matches!(self.peek(), Some('<' | '>')),
        })
    }

    /// Reads up to the second `'`.
    fn single_quotes(&mut self, word: &mut Word) -> Result<(), Refusal> {
        loop {
            match self.next() {
                Some('\'') => return Ok(()),
                Some(character) => word.add(character),
                None => return self.open_quote('\''),
            }
        }
    }

    /// Reads up to the second `"`.
    fn double_quotes(&mut self, word: &mut Word) -> Result<(), Refusal> {
        loop {
            match self.next() {
                Some('"') => return Ok(()),
                Some('\\') => {
                    let Some(next) = self.next() else {
                        return self.open_quote('"');
                    };
                    // Before all others, the `\` stays, also before `!`.
                    if !matches!(next, '"' | '\\' | '`' | '$') {
                        word.add('\\');
                    }
                    word.add(next);
                }
                Some('$') => self.dollar(word)?,
                Some('`') => return Err(Refusal::Backquote),
                Some('!') => return Err(Refusal::Exclamation),
                Some(character) => word.add(character),
                None => return self.open_quote('"'),
            }
        }
    }

    /// Reads the `?` behind a `$`.
    fn dollar(&mut self, word: &mut Word) -> Result<(), Refusal> {
        if self.next() == Some('?') {
            word.pieces.push(Piece::LastResult);
            Ok(())
        } else {
            Err(Refusal::Dollar)
        }
    }

    /// Decides about a quote that is still open at the end.
    const fn open_quote(&self, quote: char) -> Result<(), Refusal> {
        if self.is_unfinished {
            Ok(())
        } else {
            Err(Refusal::OpenQuote(quote))
        }
    }
}

/// Returns whether a character ends a word.
const fn is_end(character: char) -> bool {
    matches!(
        character,
        ' ' | '\t' | ';' | '&' | '|' | '<' | '>' | '(' | ')'
    )
}

/// Writes text so that it is one word, or a part of one, which stands for itself.
///
/// # Examples
/// ```
/// use shell::language::quote;
///
/// assert_eq!(quote("my file's.txt"), r"my\ file\'s.txt");
/// ```
#[must_use]
pub fn quote(text: &str) -> String {
    let mut quoted = String::new();
    for character in text.chars() {
        // More of them than needed does no harm.
        let is_plain = !character.is_ascii()
            || character.is_ascii_alphanumeric()
            || matches!(character, '_' | '-' | '.' | '/' | '+' | ',' | ':' | '@');
        if !is_plain {
            quoted.push('\\');
        }
        quoted.push(character);
    }
    quoted
}
