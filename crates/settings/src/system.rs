//! The settings of the system.
//!
//! **Which programs there are is no setting.** So the caller passes a table with all of them and
//! with what is built in, and gets the same table with the values of the file.

use partitions::Id;

use crate::lines::read;
use crate::mistake::{Mistake, Reason};
use crate::number::number;
use crate::{network, partition};

/// The highest priority that a program can have. `init` itself has the next one.
const MAX_PRIORITY: u64 = 61;

/// How many thousandths of the processor's time all programs can have together. The others are
/// for the root program, `init` and the kernel, see `docs/spec/process-server.md`.
pub const MAX_TIME: u64 = 920;

/// The whole time of the processor, in thousandths.
const WHOLE_TIME: u64 = 1_000;

/// The last interrupt of a computer, as in `docs/spec/process-server.md`.
const LAST_INTERRUPT: u64 = 176;

/// The last I/O port of a computer.
const LAST_PORT: u64 = 0xffff;

/// The most interrupts that a list can name.
const MAX_LIST: usize = 4;

/// The most interrupts in a range, and so the most that a program can have.
const MAX_RANGE: usize = 8;

/// The value of a range of interrupts without any.
const NONE: &str = "none";

/// What one program of the list may use.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Program<'a> {
    /// Its name in the list, such as `files`. All terminals together have the name `terminal`,
    /// and all shells `shell`.
    pub name: &'a str,
    /// How many programs have this name. Each of them gets [`memory`](Self::memory)
    /// and [`time`](Self::time).
    pub count: u32,
    /// The names of the servers that it uses. It must have a lower priority than each of them.
    /// A name that is not in the table does not count.
    pub uses: &'a [&'a str],
    /// `….priority`, from [`lowest_priority`](Self::lowest_priority) to 61.
    pub priority: u64,
    /// The lowest priority that the file can choose, at least 1. A program that starts others
    /// must stay above them.
    pub lowest_priority: u64,
    /// `….memory`.
    pub memory: Memory,
    /// `….time`, in thousandths of the processor's time. `None` for a program that uses the
    /// share of `init`.
    pub time: Option<u64>,
    /// The lowest time that the file can choose, at least 1. If the program stands for several
    /// that share its time, each of them needs something.
    pub lowest_time: u64,
    /// `….ports`.
    pub ports: Option<Ports>,
    /// `….interrupts`. The file names them in the same way as the value that is built in: as a
    /// list, or as a range.
    pub interrupts: Interrupts,
}

/// How much memory a program gets.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Memory {
    /// So many Pages. These come first.
    Pages(u64),
    /// This part of what is left after them.
    Share(Share),
}

/// A part of something, such as 2/6.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Share {
    /// The number above the line.
    parts: u64,
    /// The number below the line.
    whole: u64,
}

impl Share {
    /// Returns `None` if there would be nothing in it, or more than everything.
    #[must_use]
    pub const fn new(parts: u64, whole: u64) -> Option<Self> {
        if parts == 0 || parts > whole {
            None
        } else {
            Some(Self { parts, whole })
        }
    }

    /// Returns this part of `pages`, rounded down.
    ///
    /// # Examples
    /// ```
    /// use settings::Share;
    ///
    /// assert_eq!(Share::new(2, 6).unwrap().of(1_000), 333);
    /// ```
    #[must_use]
    pub fn of(self, pages: u64) -> u64 {
        // The product of two numbers of 64 bits fits, and `whole` is never 0.
        let product = u128::from(pages).checked_mul(self.parts.into());
        let share = product.and_then(|product| product.checked_div(self.whole.into()));
        // It is at most `pages`.
        share.and_then(|share| share.try_into().ok()).unwrap_or(0)
    }
}

/// I/O ports in a row.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Ports {
    /// The first one.
    first: u64,
    /// The last one, which can be the same.
    last: u64,
}

impl Ports {
    /// Returns `None` if the last port comes before the first one, or if a computer has no such
    /// port.
    #[must_use]
    pub const fn new(first: u64, last: u64) -> Option<Self> {
        if first <= last && last <= LAST_PORT {
            Some(Self { first, last })
        } else {
            None
        }
    }

    /// Returns the first port.
    #[must_use]
    pub const fn first(self) -> u64 {
        self.first
    }

    /// Returns how many there are, at least 1.
    #[must_use]
    pub const fn count(self) -> u64 {
        // `new` has made sure that nothing overflows here.
        self.last.saturating_sub(self.first).saturating_add(1)
    }
}

/// Up to four interrupts in a list, or up to eight in a row. The default is a list without any.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Interrupts {
    /// The numbers. The empty places are at the end.
    numbers: [Option<u64>; MAX_RANGE],
    /// Whether they are a range.
    is_range: bool,
}

impl Interrupts {
    /// A range without any.
    pub const EMPTY_RANGE: Self = Self {
        numbers: [None; MAX_RANGE],
        is_range: true,
    };

    /// Makes a list. Returns `None` if there are more than four, if one comes twice, or if a
    /// computer has no such interrupt.
    #[must_use]
    pub fn new(numbers: impl IntoIterator<Item = u64>) -> Option<Self> {
        numbers.into_iter().try_fold(Self::default(), Self::with)
    }

    /// Makes a range. Returns `None` if the last interrupt comes before the first one, if there
    /// are more than eight, or if a computer has no such interrupt.
    ///
    /// # Examples
    /// ```
    /// use settings::Interrupts;
    ///
    /// let interrupts = Interrupts::range(129, 131).unwrap();
    /// assert!(interrupts.numbers().eq([129, 130, 131]));
    /// assert_eq!(Interrupts::range(129, 137), None);
    /// ```
    #[must_use]
    pub fn range(first: u64, last: u64) -> Option<Self> {
        let mut numbers = first..=last;
        // This ends after nine at most.
        let range = numbers.try_fold(Self::EMPTY_RANGE, Self::with)?;
        (range != Self::EMPTY_RANGE).then_some(range)
    }

    /// Adds one, if the conditions stay true.
    fn with(mut self, number: u64) -> Option<Self> {
        if number > LAST_INTERRUPT || self.numbers().any(|other| other == number) {
            return None;
        }
        let most = if self.is_range { MAX_RANGE } else { MAX_LIST };
        let mut places = self.numbers.iter_mut().take(most);
        *places.find(|place| place.is_none())? = Some(number);
        Some(self)
    }

    /// Returns the numbers, in the order of the file.
    pub fn numbers(self) -> impl Iterator<Item = u64> {
        self.numbers.into_iter().flatten()
    }
}

/// The lines whose values count for one program, as far as a check across several settings can
/// still refuse them.
#[derive(Clone, Copy, Debug, Default)]
struct Lines {
    /// The one with the priority.
    priority: Option<u32>,
    /// The one with the memory.
    memory: Option<u32>,
    /// The one with the time.
    time: Option<u32>,
}

/// Reads `system.conf`. `built_in` has all programs with the values that count without a file.
///
/// `report` hears of each mistake: first those of single lines in their order, then those that
/// only show when all lines are known.
///
/// - **If all shares together are more than 1,** no share of the file counts. Numbers of Pages in
///   the file still do. If a sum has more than 128 bits below the line, it counts as more than 1.
/// - **If all amounts of time together are more than [`MAX_TIME`],** no amount of the file counts.
/// - **If a program does not have a lower priority than a server that it uses,** the priorities of
///   both do not count, as far as they are from the file. This repeats until the order is right.
///
/// It also reports the mistakes in `disk.partition`, but [`disk_partition`](crate::disk_partition)
/// returns the value. The same goes for `network` and [`uses_network`](crate::uses_network).
///
/// All three checks rely on a `built_in` that has no such mistake itself.
///
/// # Examples
/// ```
/// use settings::{Interrupts, Memory, Program, Reason};
///
/// let log = Program {
///     name: "log",
///     count: 1,
///     uses: &[],
///     priority: 58,
///     lowest_priority: 1,
///     memory: Memory::Pages(500),
///     time: Some(30),
///     lowest_time: 1,
///     ports: None,
///     interrupts: Interrupts::default(),
/// };
/// let clock = Program { name: "clock", uses: &["log"], priority: 55, ..log };
///
/// let file = b"clock.interrupts = 176\nclock.priority = 60\nlog.memory = 0x200\n";
/// let mut mistakes = Vec::new();
/// let [log, clock] = settings::system(file, &[log, clock], |mistake| mistakes.push(mistake));
/// assert_eq!(log.memory, Memory::Pages(512));
/// assert!(clock.interrupts.numbers().eq([176]));
/// // `log` has only 58.
/// assert_eq!(clock.priority, 55);
/// assert_eq!(mistakes[0].line, Some(2));
/// assert_eq!(mistakes[0].reason, Reason::WrongOrder);
/// ```
pub fn system<'a, const N: usize>(
    file: &[u8],
    built_in: &[Program<'a>; N],
    mut report: impl FnMut(Mistake),
) -> [Program<'a>; N] {
    let mut programs = *built_in;
    let mut lines = [Lines::default(); N];
    let mut partition = None;
    read(file, &mut report, |line, name, value| {
        if name == partition::NAME {
            let id = Id::parse(value).ok_or(Reason::WrongValue)?;
            let is_same = *partition.get_or_insert(id) == id;
            return is_same.then_some(()).ok_or(Reason::OtherPartition);
        }
        if name == network::NAME {
            let is_right = network::value(value).is_some();
            return is_right.then_some(()).ok_or(Reason::WrongValue);
        }
        let (name, setting) = name.split_once('.').ok_or(Reason::UnknownName)?;
        let mut both = programs.iter_mut().zip(&mut lines);
        let found = both.find(|(program, _)| program.name == name);
        let (program, lines) = found.ok_or(Reason::UnknownName)?;
        match setting {
            "priority" => {
                let allowed = program.lowest_priority..=MAX_PRIORITY;
                let priority = number(value).filter(|one| allowed.contains(one));
                program.priority = priority.ok_or(Reason::WrongValue)?;
                lines.priority = Some(line);
            }
            "memory" => {
                program.memory = memory(value).ok_or(Reason::WrongValue)?;
                lines.memory = Some(line);
            }
            "time" => {
                let allowed = program.lowest_time..=WHOLE_TIME;
                let time = number(value).filter(|one| allowed.contains(one));
                program.time = Some(time.ok_or(Reason::WrongValue)?);
                lines.time = Some(line);
            }
            "ports" => program.ports = Some(ports(value).ok_or(Reason::WrongValue)?),
            "interrupts" => {
                let interrupts = if program.interrupts.is_range {
                    interrupt_range(value)
                } else {
                    interrupt_list(value)
                };
                program.interrupts = interrupts.ok_or(Reason::WrongValue)?;
            }
            _ => return Err(Reason::UnknownName),
        }
        Ok(())
    });
    check_shares(&mut programs, built_in, &mut lines, &mut report);
    check_time(&mut programs, built_in, &mut lines, &mut report);
    check_order(&mut programs, built_in, &mut lines, &mut report);
    programs
}

/// Reads a number of Pages, or a share.
fn memory(value: &str) -> Option<Memory> {
    match value.split_once('/') {
        Some((parts, whole)) => Share::new(number(parts)?, number(whole)?).map(Memory::Share),
        None => number(value).filter(|pages| *pages > 0).map(Memory::Pages),
    }
}

/// Reads the first and the last port.
fn ports(value: &str) -> Option<Ports> {
    let (first, last) = value.split_once('-')?;
    Ports::new(number(first)?, number(last)?)
}

/// Reads the first and the last interrupt, or `none`.
fn interrupt_range(value: &str) -> Option<Interrupts> {
    if value == NONE {
        return Some(Interrupts::EMPTY_RANGE);
    }
    let (first, last) = value.split_once('-')?;
    Interrupts::range(number(first)?, number(last)?)
}

/// Reads one to four numbers with spaces between them.
fn interrupt_list(value: &str) -> Option<Interrupts> {
    let mut interrupts = Interrupts::default();
    for text in value.split(' ').filter(|text| !text.is_empty()) {
        interrupts = interrupts.with(number(text)?)?;
    }
    (interrupts != Interrupts::default()).then_some(interrupts)
}

/// Takes all shares of the file back if they are too many together with the others.
fn check_shares<const N: usize>(
    programs: &mut [Program<'_>; N],
    built_in: &[Program<'_>; N],
    lines: &mut [Lines; N],
    report: &mut impl FnMut(Mistake),
) {
    if shares_fit(programs) {
        return;
    }
    for ((program, built_in), lines) in programs.iter_mut().zip(built_in).zip(lines) {
        if matches!(program.memory, Memory::Share(_))
            && let Some(line) = lines.memory.take()
        {
            program.memory = built_in.memory;
            report(Mistake {
                line: Some(line),
                reason: Reason::TooManyShares,
            });
        }
    }
}

/// Returns whether all shares together are at most 1.
fn shares_fit(programs: &[Program<'_>]) -> bool {
    // The sum so far, as a fraction that cannot be made shorter.
    let mut sum = Some((0, 1));
    for program in programs {
        if let Memory::Share(share) = program.memory {
            sum = sum.and_then(|sum| add(sum, share, program.count));
        }
    }
    sum.is_some()
}

/// Adds a share `count` times. Returns `None` if the sum is above 1, or has too many bits.
///
/// It calculates with whole numbers, because 1/3 + 2/3 must be exactly 1.
fn add((parts, whole): (u128, u128), share: Share, count: u32) -> Option<(u128, u128)> {
    let more = u128::from(share.parts).checked_mul(count.into())?;
    let share_whole = u128::from(share.whole);
    let common = common_divisor(whole, share_whole);
    let (scale, other_scale) = (share_whole.checked_div(common)?, whole.checked_div(common)?);
    let parts = parts.checked_mul(scale)?;
    let parts = parts.checked_add(more.checked_mul(other_scale)?)?;
    let whole = whole.checked_mul(scale)?;
    if parts > whole {
        return None;
    }
    let common = common_divisor(parts, whole);
    Some((parts.checked_div(common)?, whole.checked_div(common)?))
}

/// Returns the largest number that divides both, by Euclid's method.
fn common_divisor(mut a: u128, mut b: u128) -> u128 {
    while let Some(rest) = a.checked_rem(b) {
        (a, b) = (b, rest);
    }
    a
}

/// Takes all amounts of time of the file back if they are too much together with the others.
fn check_time<const N: usize>(
    programs: &mut [Program<'_>; N],
    built_in: &[Program<'_>; N],
    lines: &mut [Lines; N],
    report: &mut impl FnMut(Mistake),
) {
    let time = programs.iter().fold(0, |sum: u64, program| {
        let each = program.time.unwrap_or(0);
        sum.saturating_add(each.saturating_mul(program.count.into()))
    });
    if time <= MAX_TIME {
        return;
    }
    for ((program, built_in), lines) in programs.iter_mut().zip(built_in).zip(lines) {
        if let Some(line) = lines.time.take() {
            program.time = built_in.time;
            report(Mistake {
                line: Some(line),
                reason: Reason::TooMuchTime,
            });
        }
    }
}

/// Takes back each priority of the file that breaks the order, until none does.
fn check_order<const N: usize>(
    programs: &mut [Program<'_>; N],
    built_in: &[Program<'_>; N],
    lines: &mut [Lines; N],
    report: &mut impl FnMut(Mistake),
) {
    // Each round but the last one takes back at least one priority, so this ends.
    loop {
        // All that break it now go together. So the order of the table does not matter.
        let before = *programs;
        let mut is_right = true;
        for ((program, built_in), lines) in programs.iter_mut().zip(built_in).zip(&mut *lines) {
            let is_wrong = before
                .iter()
                .any(|other| breaks_order(program, other) || breaks_order(other, program));
            if is_wrong && let Some(line) = lines.priority.take() {
                program.priority = built_in.priority;
                is_right = false;
                report(Mistake {
                    line: Some(line),
                    reason: Reason::WrongOrder,
                });
            }
        }
        if is_right {
            return;
        }
    }
}

/// Returns whether `client` uses `server` and does not have a lower priority.
fn breaks_order(client: &Program<'_>, server: &Program<'_>) -> bool {
    client.priority >= server.priority && client.uses.contains(&server.name)
}
