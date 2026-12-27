//! The terminal, with `ioctl` and its settings.
//!
//! The terminal itself knows only four switches, and keeps a number for this layer. In there are
//! all other settings of `termios`: how they differ from the usual ones, so that 0 means the
//! usual ones.

use protocol::Name;
use protocol::programs::Recipients;
use protocol::terminal::Mode;
use runtime::root::RootCalls;
use runtime::terminal::Terminal;

use crate::caller::Caller;
use crate::errno::{About, Answer, Errno};
use crate::layer::{Layer, Machine};
use crate::numbers::{device, request};
use crate::table::Object;

/// How many keys the settings have.
const KEYS: usize = 19;
/// The place of `VTIME` among them.
const TIME: usize = 5;
/// The place of `VMIN` among them.
const LEAST: usize = 6;

/// The keys that Hyle has: `VINTR`, `VQUIT`, `VERASE`, `VKILL`, `VEOF` and `VWERASE`. All others
/// are `_POSIX_VDISABLE`, which is 0.
const FIXED_KEYS: [(usize, u8); 6] = [(0, 3), (1, 28), (2, 127), (3, 21), (4, 4), (14, 23)];

/// `ICRNL` in the settings for input.
const ENTER_IS_10: u32 = 0o400;
/// `ISIG`, `ICANON` and `ECHO` in the settings for lines.
const STOPS: u32 = 1;
/// See [`STOPS`].
const BY_LINES: u32 = 2;
/// See [`STOPS`].
const SHOWS: u32 = 8;
/// `IEXTEN`, whose bit is too high for the number.
const EXTENDED: u32 = 0o100_000;
/// `XCASE`, which nobody uses. Its bit in the number stands for [`EXTENDED`].
const UNUSED: u32 = 4;

/// What `tcgetattr` and `tcsetattr` pass, in the order of the library. The library has more keys
/// and the speed behind that, which it works out itself.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Settings {
    /// The settings for input.
    pub input: u32,
    /// The settings for output.
    pub output: u32,
    /// The settings for the line, with the speed.
    pub control: u32,
    /// The settings for editing.
    pub local: u32,
    /// Always 0.
    pub discipline: u8,
    /// The keys, and the two numbers among them.
    pub keys: [u8; KEYS],
}

/// The usual settings, apart from the four switches of the terminal: `IUTF8`, then `OPOST` and
/// `ONLCR`, then the speed 38,400 with `CS8` and `CREAD`, then `ECHOE`, `ECHOK`, `ECHOCTL`,
/// `ECHOKE` and `IEXTEN`.
const USUAL: [u32; 4] = [0o40_000, 5, 0o277, 0o5_060 | EXTENDED];

/// Where the parts lie in the number: each with its size in bits. The least number of bytes and
/// the time come behind them, with 8 bits each.
const SIZES: [u32; 4] = [15, 7, 13, 12];

impl Settings {
    /// Makes them from what the terminal keeps.
    #[must_use]
    pub fn new(mode: Mode, number: u64) -> Self {
        let mut rest = number;
        let mut parts = USUAL;
        for (part, size) in parts.iter_mut().zip(SIZES) {
            let mask = (1_u64 << size) - 1;
            *part ^= u32::try_from(rest & mask).unwrap_or(0);
            rest >>= size;
        }
        let [least, time, ..] = rest.to_le_bytes();
        let [mut input, output, control, mut local] = parts;
        // The bit of `XCASE` is that of `IEXTEN` in the number.
        if local & UNUSED != 0 {
            local ^= UNUSED | EXTENDED;
        }
        if mode.enter_is_10 {
            input |= ENTER_IS_10;
        }
        let switches = [
            (mode.stops, STOPS),
            (mode.by_lines, BY_LINES),
            (mode.shows, SHOWS),
        ];
        for (_, bit) in switches.into_iter().filter(|(is_on, _)| *is_on) {
            local |= bit;
        }
        let mut keys = [0; KEYS];
        for (place, key) in FIXED_KEYS
            .into_iter()
            .chain([(LEAST, least ^ 1), (TIME, time)])
        {
            if let Some(entry) = keys.get_mut(place) {
                *entry = key;
            }
        }
        Self {
            input,
            output,
            control,
            local,
            discipline: 0,
            keys,
        }
    }

    /// Undoes [`Settings::new`]. What the terminal cannot keep is lost, such as other keys.
    #[must_use]
    pub fn split(&self) -> (Mode, u64) {
        let mode = Mode {
            by_lines: self.local & BY_LINES != 0,
            shows: self.local & SHOWS != 0,
            stops: self.local & STOPS != 0,
            enter_is_10: self.input & ENTER_IS_10 != 0,
        };
        let mut local = (self.local ^ (USUAL[3])) & !(STOPS | BY_LINES | SHOWS | UNUSED);
        if local & EXTENDED != 0 {
            local ^= UNUSED | EXTENDED;
        }
        let parts = [
            (self.input & !ENTER_IS_10) ^ USUAL[0],
            self.output ^ USUAL[1],
            self.control ^ USUAL[2],
            local,
        ];
        let key = |place: usize| self.keys.get(place).copied().unwrap_or(0);
        let mut number = u64::from(key(TIME)) << 8 | u64::from(key(LEAST) ^ 1);
        for (part, size) in parts.into_iter().zip(SIZES).rev() {
            let mask = (1_u64 << size) - 1;
            number = number << size | u64::from(part) & mask;
        }
        (mode, number)
    }

    /// Returns the least number of bytes for which `read` waits, and for how many tenths of a
    /// second. `None` if the terminal reads by lines.
    #[must_use]
    pub fn patience(&self) -> Option<(u8, u8)> {
        let key = |place: usize| self.keys.get(place).copied().unwrap_or(0);
        (self.local & BY_LINES == 0).then(|| (key(LEAST), key(TIME)))
    }
}

impl<C: RootCalls, M: Machine> Layer<C, M> {
    /// Returns the terminal behind a service.
    fn terminal_at(&self, service: Name) -> Result<Terminal<'_, C>, Errno> {
        self.link(service).map(Terminal::new)
    }

    /// Returns the terminal to which a descriptor leads.
    fn terminal_of(&self, number: u64) -> Result<Terminal<'_, C>, Errno> {
        match &self.table.get(number)?.object {
            Object::Stream(open) if self.is_terminal_service(open.service) => {
                self.terminal_at(open.service)
            }
            _ => Err(Errno::ENOTTY),
        }
    }

    /// Returns the settings of a terminal.
    pub(crate) fn settings(&self, service: Name) -> Result<Settings, Errno> {
        let settings = self.terminal_at(service)?.mode();
        let (mode, number) = settings.map_err(|failure| About::Other.errno(failure))?;
        Ok(Settings::new(mode, number))
    }

    /// Makes sure that this program may read from the terminal: no other group of its session is
    /// in front.
    pub(crate) fn check_front(&self, service: Name) -> Result<(), Errno> {
        let error = |failure| About::Other.errno(failure);
        let Some(front) = self.terminal_at(service)?.front().map_err(error)? else {
            return Ok(());
        };
        let (own, _) = self.root.group_of(None).map_err(error)?;
        // If nobody of the session is in this group, nobody could read otherwise.
        let is_other = front != own && self.is_group(front.get());
        (!is_other).then_some(()).ok_or(Errno::EIO)
    }

    /// Returns whether another program of the session is in this group.
    fn is_group(&self, group: u64) -> bool {
        self.root
            .send_signal(Recipients::Group(group), None)
            .is_ok()
    }

    /// `ioctl`.
    fn device_control(&self, caller: Caller, [number, wish, value]: [u64; 3]) -> Answer {
        let error = |failure| About::Other.errno(failure);
        let terminal = self.terminal_of(number)?;
        match wish & 0xffff_ffff {
            device::TCGETS => {
                let (mode, number) = terminal.mode().map_err(error)?;
                caller.write(value, Settings::new(mode, number));
            }
            device::TCSETS | device::TCSETSW | device::TCSETSF => {
                let (mode, number) = caller.read::<Settings>(value).split();
                if wish & 0xffff_ffff == device::TCSETSF {
                    terminal.forget().map_err(error)?;
                }
                terminal.set_mode(mode, number).map_err(error)?;
            }
            device::TIOCGWINSZ => {
                let size = terminal.size().map_err(error)?;
                let part = |number: u64| u16::try_from(number).unwrap_or(u16::MAX);
                caller.write(value, [part(size.rows), part(size.columns), 0, 0]);
            }
            device::TIOCSWINSZ => return Err(Errno::EPERM),
            device::TIOCGPGRP => {
                // Nobody has the number 0 as its group.
                let front = terminal
                    .front()
                    .map_err(error)?
                    .map_or(0, |group| group.get());
                caller.write(value, i32::try_from(front).unwrap_or(i32::MAX));
            }
            device::TIOCSPGRP => {
                let group = u64::try_from(caller.read::<i32>(value)).ok();
                let group = group.and_then(protocol::ProgramNumber::new);
                let group = group.ok_or(Errno::EINVAL)?;
                let (own, _) = self.root.group_of(None).map_err(error)?;
                if group != own && !self.is_group(group.get()) {
                    return Err(Errno::EPERM);
                }
                terminal.set_front(Some(group)).map_err(error)?;
            }
            device::TIOCGSID => {
                let (_, session) = self.root.group_of(None).map_err(error)?;
                caller.write(value, i32::try_from(session.get()).unwrap_or(i32::MAX));
            }
            // 0 is for what was typed, 1 for what was printed, which has arrived already, and 2
            // for both.
            device::TCFLSH if value == 1 => {}
            device::TCFLSH if value == 0 || value == 2 => terminal.forget().map_err(error)?,
            device::TCFLSH => return Err(Errno::EINVAL),
            // Waiting until all is printed, and things that only a real line can do.
            device::TCXONC if value > 3 => return Err(Errno::EINVAL),
            device::TCSBRK | device::TCXONC => {}
            _ => return Err(Errno::ENOTTY),
        }
        Ok(0)
    }

    /// Carries out the requests of this part. `None` if the number belongs to another one.
    pub(crate) fn attempt_terminal(
        &mut self,
        caller: Caller,
        number: u64,
        [a, b, c, ..]: [u64; 6],
    ) -> Option<Answer> {
        (number == request::IOCTL).then(|| self.device_control(caller, [a, b, c]))
    }
}
