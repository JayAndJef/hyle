//! Which programs there are, what they may do, and who depends on whom.
//!
//! This is the table of `docs/spec/init.md`. Everything that can become a setting later stands
//! here.

use protocol::programs::{Permission, PortRange};
use protocol::terminal::TerminalNumber;
use protocol::{Name, clock, files, keyboard, log, power, screen};

/// How many programs there are: six servers, four terminals and four shells.
pub const COUNT: usize = 14;

/// One of the programs that `init` keeps running.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Program {
    /// The log server.
    Log,
    /// The clock server.
    Clock,
    /// The file server.
    Files,
    /// The power server.
    Power,
    /// The keyboard server.
    Keyboard,
    /// The screen server.
    Screen,
    /// One of the terminals.
    Terminal(TerminalNumber),
    /// The shell of this terminal.
    Shell(TerminalNumber),
}

/// How much of the RAM that `init` can give away a program gets.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Share {
    /// So many Pages. These come first.
    Pages(u64),
    /// So many sixths of what is left after them.
    Sixths(u64),
}

/// The most services that a program may use or offer here.
const MOST_SERVICES: usize = 5;

impl Program {
    /// All programs, in the order in which they are started. Nobody depends on a later one.
    pub const ALL: [Self; COUNT] = {
        let [a, b, c, d] = TerminalNumber::ALL;
        [
            Self::Log,
            Self::Clock,
            Self::Files,
            Self::Power,
            Self::Keyboard,
            Self::Screen,
            Self::Terminal(a),
            Self::Terminal(b),
            Self::Terminal(c),
            Self::Terminal(d),
            Self::Shell(a),
            Self::Shell(b),
            Self::Shell(c),
            Self::Shell(d),
        ]
    };

    /// Returns the name of its file in the archive.
    #[must_use]
    pub const fn file(self) -> &'static str {
        match self {
            Self::Log => log::SERVICE,
            Self::Clock => clock::SERVICE,
            Self::Files => files::SERVICE,
            Self::Power => power::SERVICE,
            Self::Keyboard => keyboard::SERVICE,
            Self::Screen => screen::SERVICE,
            Self::Terminal(_) => "terminal",
            Self::Shell(_) => "shell",
        }
    }

    /// Returns the name for lists. For a server, it is also that of its service.
    #[must_use]
    pub fn name(self) -> Option<Name> {
        match self {
            Self::Terminal(number) => Name::new(number.service()),
            Self::Shell(number) => match number.get() {
                1 => Name::new("shell/1"),
                2 => Name::new("shell/2"),
                3 => Name::new("shell/3"),
                _ => Name::new("shell/4"),
            },
            _ => Name::new(self.file()),
        }
    }

    /// Returns its priority. A server has a higher one than its clients, and a driver has a
    /// higher one than other servers.
    #[must_use]
    pub const fn priority(self) -> u64 {
        match self {
            Self::Log => 58,
            Self::Keyboard => 56,
            Self::Clock => 55,
            Self::Screen => 54,
            Self::Power => 53,
            Self::Files => 52,
            Self::Terminal(_) => 50,
            Self::Shell(_) => 40,
        }
    }

    /// Returns how much memory it gets, on a screen with `width` pixels in a row. A server that
    /// has a buffer for each client needs 16 Pages for each of them. A shell needs most of its
    /// share for the tools.
    ///
    /// A terminal keeps 1,000 old lines and two screens, with up to 16 bytes for each character.
    /// The smallest characters are 8 pixels wide, so that is 0.6 Pages for each pixel of a row.
    #[must_use]
    pub const fn share(self, width: u32) -> Share {
        match self {
            Self::Log | Self::Clock | Self::Keyboard | Self::Power => Share::Pages(500),
            Self::Screen => Share::Pages(1_500),
            Self::Terminal(_) => Share::Pages(1_600 + width as u64 * 3 / 5),
            Self::Files => Share::Sixths(2),
            Self::Shell(_) => Share::Sixths(1),
        }
    }

    /// Returns whether the program cannot run without the other one, because that keeps
    /// something for it. `init` stops it when the other one ends.
    #[must_use]
    pub fn needs(self, other: Self) -> bool {
        match self {
            Self::Screen => other == Self::Keyboard,
            Self::Terminal(_) => other == Self::Screen,
            Self::Shell(number) => other == Self::Files || other == Self::Terminal(number),
            _ => false,
        }
    }

    /// Returns whether the program is of any use without a screen.
    #[must_use]
    pub const fn works_without_screen(self) -> bool {
        matches!(self, Self::Log | Self::Clock | Self::Files | Self::Power)
    }

    /// Calls `each` with every service that it may offer or connect to.
    pub fn services(self, mut each: impl FnMut(Name, Permission)) {
        let connects: [Option<Self>; MOST_SERVICES] = match self {
            Self::Log => [None; MOST_SERVICES],
            Self::Clock | Self::Power | Self::Keyboard => [Some(Self::Log), None, None, None, None],
            Self::Files => [Some(Self::Log), Some(Self::Clock), None, None, None],
            Self::Screen => [Some(Self::Log), Some(Self::Keyboard), None, None, None],
            Self::Terminal(_) => [Some(Self::Log), Some(Self::Screen), None, None, None],
            Self::Shell(number) => [
                Some(Self::Log),
                Some(Self::Files),
                Some(Self::Clock),
                Some(Self::Power),
                Some(Self::Terminal(number)),
            ],
        };
        for name in connects.into_iter().flatten().filter_map(Self::name) {
            each(name, Permission::Connect);
        }
        if !matches!(self, Self::Shell(_))
            && let Some(name) = self.name()
        {
            each(name, Permission::Offer);
        }
    }

    /// Returns the ports of its device.
    #[must_use]
    pub const fn ports(self) -> Option<PortRange> {
        match self {
            Self::Log => PortRange::new(log::FIRST_PORT, log::PORT_COUNT),
            Self::Clock => PortRange::new(clock::FIRST_PORT, clock::PORT_COUNT),
            Self::Keyboard => PortRange::new(keyboard::FIRST_PORT, keyboard::PORT_COUNT),
            Self::Power => PortRange::new(power::PORT, 1),
            _ => None,
        }
    }

    /// Returns the number of its interrupt.
    #[must_use]
    pub const fn interrupt(self) -> Option<u64> {
        match self {
            Self::Clock => Some(clock::INTERRUPT),
            Self::Keyboard => Some(keyboard::INTERRUPT),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nobody_depends_on_a_later_one() {
        for (index, program) in Program::ALL.into_iter().enumerate() {
            for other in Program::ALL.into_iter().skip(index) {
                assert!(!program.needs(other), "{program:?} needs {other:?}");
            }
        }
    }

    #[test]
    fn every_server_has_a_higher_priority_than_its_clients() {
        for client in Program::ALL {
            client.services(|name, permission| {
                if permission == Permission::Connect {
                    let server = Program::ALL
                        .into_iter()
                        .find(|one| one.name() == Some(name));
                    assert!(server.is_some_and(|server| server.priority() > client.priority()));
                }
            });
        }
    }

    #[test]
    fn the_shares_are_a_whole() {
        let sixths = Program::ALL.map(|program| match program.share(1_280) {
            Share::Pages(_) => 0,
            Share::Sixths(sixths) => sixths,
        });
        assert_eq!(sixths.iter().sum::<u64>(), 6);
    }
}
