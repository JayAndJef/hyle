//! Which programs there are, what they may do, and who depends on whom.
//!
//! This is the table of `docs/spec/init.md`. [`built_in`] has what `system.conf` can change.

use alloc::format;

use protocol::programs::Permission;
use protocol::terminal::TerminalNumber;
use protocol::{
    Name, clock, disk, files, keyboard, log, network, network_cards, pci, pipes, power, random,
    screen, stick, usb_devices,
};
use settings::{Interrupts, Memory, Ports, Share};

/// How many programs there are: ten servers, up to eight drivers for USB, four terminals, four
/// shells, and three programs for the network.
pub const COUNT: usize = 29;

/// How many entries the settings have. All terminals have one together, and so have the shells and
/// the drivers for USB.
pub const KINDS: usize = 16;

/// The name of all terminals in the settings, and of their file in the archive.
const TERMINAL: &str = "terminal";

/// The same for the shells.
const SHELL: &str = "shell";

/// The same for the drivers of the USB controllers.
const USB: &str = "usb";

/// The name of the server for the network. Its services have other names.
const NET: &str = "net";

/// The name of the driver of the network card.
const VIRTIO_NET: &str = "virtio-net";

/// The priority of all tools, so a shell needs a higher one.
const TOOL_PRIORITY: u64 = 20;

/// The interrupt of the disk. It is the first one that a device can send as a message.
const DISK_INTERRUPT: u64 = 128;

/// The interrupts of the USB controllers, the first and the last one. They follow that of the disk.
const USB_INTERRUPTS: (u64, u64) = (129, 136);

/// The interrupt of the network card. It follows those of the USB controllers.
const CARD_INTERRUPT: u64 = 137;

/// How much `files` gets of what is left after all numbers of Pages.
const FILES_SHARE: Share = Share::new(2, 6).unwrap();

/// How much each shell gets of it.
const SHELL_SHARE: Share = Share::new(1, 6).unwrap();

/// The number of a USB controller that Hyle uses, from 1 to 8.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct UsbNumber(u8);

impl UsbNumber {
    /// All numbers.
    pub const ALL: [Self; 8] = [
        Self(1),
        Self(2),
        Self(3),
        Self(4),
        Self(5),
        Self(6),
        Self(7),
        Self(8),
    ];

    /// The number of the first controller.
    pub const FIRST: Self = Self(1);

    /// Returns the number.
    #[must_use]
    pub const fn get(self) -> u8 {
        self.0
    }

    /// Returns the position in a list, from 0 on.
    #[must_use]
    pub fn index(self) -> usize {
        usize::from(self.0.saturating_sub(1))
    }
}

/// One of the programs that `init` keeps running.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Program {
    /// The log server.
    Log,
    /// The clock server.
    Clock,
    /// The server that finds the devices.
    Pci,
    /// The driver of the disk, or the program for `/home` on a stick. [`Driver`] says which one.
    Disk,
    /// The server for the files on a USB stick.
    Stick,
    /// The driver of this USB controller.
    Usb(UsbNumber),
    /// The file server.
    Files,
    /// The server for pipes.
    Pipes,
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
    /// The server for random numbers, for the network and for Unix programs.
    Random,
    /// The server for the network.
    Net,
    /// The driver of the network card.
    VirtioNet,
}

impl Program {
    /// All programs, in the order in which they are started. Nobody depends on a later one.
    pub const ALL: [Self; COUNT] = {
        let [a, b, c, d] = TerminalNumber::ALL;
        let [e, f, g, h, i, j, k, l] = UsbNumber::ALL;
        [
            Self::Log,
            Self::Clock,
            Self::Pci,
            Self::Disk,
            Self::Stick,
            Self::Usb(e),
            Self::Usb(f),
            Self::Usb(g),
            Self::Usb(h),
            Self::Usb(i),
            Self::Usb(j),
            Self::Usb(k),
            Self::Usb(l),
            Self::Files,
            Self::Pipes,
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
            Self::Random,
            Self::Net,
            Self::VirtioNet,
        ]
    };

    /// Returns the name of its file in the archive, which is also its name in the settings.
    #[must_use]
    pub const fn file(self) -> &'static str {
        match self {
            Self::Log => log::SERVICE,
            Self::Clock => clock::SERVICE,
            Self::Pci => pci::SERVICE,
            Self::Disk => disk::SERVICE,
            Self::Stick => stick::SERVICE,
            Self::Usb(_) => USB,
            Self::Files => files::SERVICE,
            Self::Pipes => pipes::SERVICE,
            Self::Power => power::SERVICE,
            Self::Keyboard => keyboard::SERVICE,
            Self::Screen => screen::SERVICE,
            Self::Terminal(_) => TERMINAL,
            Self::Shell(_) => SHELL,
            Self::Random => random::SERVICE,
            Self::Net => NET,
            Self::VirtioNet => VIRTIO_NET,
        }
    }

    /// Returns the name for lists. For a server, it is also that of its service. The drivers for
    /// USB and that of the network card offer none, and the services of `net` have other names.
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
            Self::Usb(number) => Name::new(&format!("{USB}/{}", number.get())),
            _ => Name::new(self.file()),
        }
    }

    /// Returns the servers to which it may connect, by their [files](Self::file). A shell gets
    /// its own terminal alone. [`Driver::Stick`] uses only `log` and `clock`.
    #[must_use]
    pub const fn uses(self) -> &'static [&'static str] {
        match self {
            Self::Log => &[],
            Self::Clock | Self::Pci | Self::Pipes | Self::Power | Self::Keyboard | Self::Random => {
                &[log::SERVICE]
            }
            Self::Disk => &[log::SERVICE, clock::SERVICE, pci::SERVICE],
            Self::Stick => &[log::SERVICE, clock::SERVICE],
            Self::Usb(_) => &[
                log::SERVICE,
                clock::SERVICE,
                pci::SERVICE,
                keyboard::SERVICE,
                stick::SERVICE,
            ],
            Self::Files => &[log::SERVICE, clock::SERVICE, disk::SERVICE, stick::SERVICE],
            Self::Screen => &[log::SERVICE, keyboard::SERVICE],
            Self::Terminal(_) => &[log::SERVICE, screen::SERVICE],
            Self::Shell(_) => &[
                log::SERVICE,
                files::SERVICE,
                clock::SERVICE,
                pipes::SERVICE,
                power::SERVICE,
                random::SERVICE,
                NET,
                TERMINAL,
            ],
            Self::Net => &[log::SERVICE, clock::SERVICE, random::SERVICE],
            Self::VirtioNet => &[log::SERVICE, clock::SERVICE, pci::SERVICE, NET],
        }
    }

    /// Returns whether the program cannot run without the other one, because that keeps
    /// something for it. `init` stops it when the other one ends. [`Driver::Stick`] has no device, so
    /// it needs nobody.
    #[must_use]
    pub fn needs(self, other: Self) -> bool {
        match self {
            Self::Disk | Self::Usb(_) | Self::VirtioNet => other == Self::Pci,
            Self::Screen => other == Self::Keyboard,
            Self::Terminal(_) => other == Self::Screen,
            Self::Shell(number) => {
                [Self::Files, Self::Pipes, Self::Terminal(number)].contains(&other)
            }
            _ => false,
        }
    }

    /// Returns whether the other one must offer its service before `init` starts this program.
    /// Either this program connects to it at once and does not try again, or `init` has to ask
    /// it for something.
    ///
    /// `files` is not here, because `init` waits for it and for `disk` in any case. The drivers for
    /// USB connect to `keyboard` only when somebody presses a key. Nobody waits for `stick`: the
    /// drivers and `files` try again when they need it. Nobody waits for the programs for the network
    /// either, and the driver of the card waits for `pci` in a way of its own, see
    /// [`network`](crate::network).
    #[must_use]
    pub fn waits_for(self, other: Self) -> bool {
        match self {
            Self::Log => false,
            Self::Disk | Self::Usb(_) => [Self::Log, Self::Clock, Self::Pci].contains(&other),
            Self::Stick => [Self::Log, Self::Clock].contains(&other),
            Self::Screen => [Self::Log, Self::Keyboard].contains(&other),
            Self::Terminal(_) => [Self::Log, Self::Screen].contains(&other),
            Self::Shell(number) => [Self::Log, Self::Terminal(number)].contains(&other),
            _ => other == Self::Log,
        }
    }

    /// Returns whether the program is of any use without a screen.
    #[must_use]
    pub const fn works_without_screen(self) -> bool {
        !matches!(
            self,
            Self::Stick
                | Self::Usb(_)
                | Self::Keyboard
                | Self::Screen
                | Self::Terminal(_)
                | Self::Shell(_)
                | Self::Random
                | Self::Net
                | Self::VirtioNet
        )
    }

    /// Returns whether the program starts only when `init` knows the settings of the user. The
    /// others must run before, because the settings are in a file.
    #[must_use]
    pub const fn waits_for_settings(self) -> bool {
        !matches!(
            self,
            Self::Log
                | Self::Clock
                | Self::Pci
                | Self::Disk
                | Self::Stick
                | Self::Usb(_)
                | Self::Files
        )
    }

    /// Calls `each` with every service that it may offer or connect to. For [`Program::Disk`],
    /// [`Driver::services`] knows more.
    ///
    /// A driver for USB may also connect to `usb-disks`, but only while `init` looks for `/home` on a
    /// stick.
    pub fn services(self, mut each: impl FnMut(Name, Permission)) {
        for server in self.uses() {
            let name = match self {
                Self::Shell(number) if *server == TERMINAL => Self::Terminal(number).name(),
                // `stick` has another service for them, so that they never take the place of `files`.
                Self::Usb(_) if *server == stick::SERVICE => Name::new(usb_devices::SERVICE),
                Self::VirtioNet if *server == NET => Name::new(network_cards::SERVICE),
                // It passes both on to single programs.
                Self::Shell(_) if *server == NET => {
                    if let Some(name) = Name::new(network::LISTEN_SERVICE) {
                        each(name, Permission::Connect);
                    }
                    Name::new(network::SERVICE)
                }
                _ => Name::new(server),
            };
            if let Some(name) = name {
                each(name, Permission::Connect);
            }
        }
        let own = self.name().filter(|_| {
            !matches!(
                self,
                Self::Shell(_) | Self::Usb(_) | Self::Net | Self::VirtioNet
            )
        });
        let others: &[&str] = match self {
            Self::Stick => &[usb_devices::SERVICE],
            Self::Net => &[
                network::SERVICE,
                network::LISTEN_SERVICE,
                network_cards::SERVICE,
            ],
            _ => &[],
        };
        let others = others.iter().filter_map(|name| Name::new(name));
        for name in own.into_iter().chain(others) {
            each(name, Permission::Offer);
        }
    }
}

/// The programs that can be [`Program::Disk`]. Only one of them ever serves.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Driver {
    /// For virtio disks.
    Virtio,
    /// For NVMe disks.
    Nvme,
    /// For a partition on a USB stick. It has no device, because the drivers for USB have it.
    Stick,
}

impl Driver {
    /// Returns the name of its file in the archive, which is also its name in lists. Its service
    /// has the name `disk` in all cases, and so have its settings. Only the priority of
    /// [`Driver::Stick`] is that of [`Program::Stick`], because the drivers for USB use both.
    #[must_use]
    pub const fn file(self) -> &'static str {
        match self {
            Self::Virtio => disk::SERVICE,
            Self::Nvme => "nvme",
            Self::Stick => "stick-disk",
        }
    }

    /// Calls `each` with every service that it may offer or connect to.
    pub fn services(self, mut each: impl FnMut(Name, Permission)) {
        if self != Self::Stick {
            return Program::Disk.services(each);
        }
        for (service, permission) in [
            (log::SERVICE, Permission::Connect),
            (clock::SERVICE, Permission::Connect),
            (disk::SERVICE, Permission::Offer),
            (usb_devices::DISKS_SERVICE, Permission::Offer),
        ] {
            if let Some(name) = Name::new(service) {
                each(name, permission);
            }
        }
    }
}

/// Returns what `system.conf` can change, as it is without that file, on a screen with `width`
/// pixels in a row. Each entry has the name of a [file](Program::file).
///
/// **Priorities:** a server has a higher one than its clients, and a driver has a higher one
/// than other servers.
///
/// **Memory:** a server that has a buffer for each client needs 16 Pages for each of them, and
/// `files` needs 64 for each of the first 16.
/// `pipes` needs 16 more for each pipe, and four shells with 7 commands each need 1,100 in all.
/// A shell needs most of its share for the tools. A terminal keeps 1,000 old lines and two
/// screens, with up to 16 bytes for each character. The smallest characters are 8 pixels wide,
/// so that is 0.6 Pages for each pixel of a row.
///
/// `stick` needs 18 for its client `files`, 16 for each driver, and the rest for the tables of a
/// file system.
///
/// The drivers for USB share theirs, so with 8 controllers each one has 350 Pages.
///
/// **Time:** together, this is all that `init` can give away. The tools use that of their shell. The
/// drivers for USB share theirs too. Without a USB controller, the shells get that and the time of
/// `stick`. Without a network card, they get that of the last two, and that of `random` if it does not
/// run either.
#[must_use]
pub fn built_in(width: u32) -> [settings::Program<'static>; KINDS] {
    let [number, ..] = TerminalNumber::ALL;
    let entry = |program: Program, priority, time, memory| settings::Program {
        name: program.file(),
        count: 1,
        uses: program.uses(),
        priority,
        lowest_priority: 1,
        memory,
        time: Some(time),
        lowest_time: 1,
        ports: None,
        interrupts: Interrupts::default(),
    };
    let ports = |first: u64, count: u64| Ports::new(first, first.saturating_add(count - 1));
    let interrupt = |number| Interrupts::new([number]).unwrap_or_default();
    let terminal = u64::from(width).saturating_mul(3) / 5;
    [
        settings::Program {
            ports: ports(log::FIRST_PORT, log::PORT_COUNT),
            ..entry(Program::Log, 58, 30, Memory::Pages(500))
        },
        settings::Program {
            ports: ports(clock::FIRST_PORT, clock::PORT_COUNT),
            interrupts: interrupt(clock::INTERRUPT),
            ..entry(Program::Clock, 56, 30, Memory::Pages(500))
        },
        entry(Program::Pci, 57, 10, Memory::Pages(500)),
        settings::Program {
            interrupts: interrupt(DISK_INTERRUPT),
            ..entry(Program::Disk, 54, 60, Memory::Pages(800))
        },
        entry(Program::Stick, 55, 12, Memory::Pages(1_200)),
        settings::Program {
            // At least 1 for each.
            lowest_time: 8,
            interrupts: Interrupts::range(USB_INTERRUPTS.0, USB_INTERRUPTS.1).unwrap_or_default(),
            ..entry(Program::Usb(UsbNumber::FIRST), 54, 20, Memory::Pages(2_800))
        },
        entry(Program::Files, 52, 70, Memory::Share(FILES_SHARE)),
        entry(Program::Pipes, 51, 20, Memory::Pages(2_000)),
        settings::Program {
            ports: ports(power::PORT, 1),
            ..entry(Program::Power, 53, 10, Memory::Pages(500))
        },
        settings::Program {
            ports: ports(keyboard::FIRST_PORT, keyboard::PORT_COUNT),
            interrupts: interrupt(keyboard::INTERRUPT),
            ..entry(Program::Keyboard, 56, 30, Memory::Pages(500))
        },
        entry(Program::Screen, 54, 60, Memory::Pages(1_500)),
        settings::Program {
            count: 4,
            ..entry(
                Program::Terminal(number),
                50,
                25,
                Memory::Pages(terminal.saturating_add(1_600)),
            )
        },
        settings::Program {
            count: 4,
            lowest_priority: TOOL_PRIORITY + 1,
            ..entry(Program::Shell(number), 40, 109, Memory::Share(SHELL_SHARE))
        },
        entry(Program::Random, 57, 2, Memory::Pages(500)),
        entry(Program::Net, 53, 20, Memory::Pages(2_700)),
        settings::Program {
            interrupts: interrupt(CARD_INTERRUPT),
            ..entry(Program::VirtioNet, 52, 10, Memory::Pages(400))
        },
    ]
}

#[cfg(test)]
mod tests {
    use alloc::string::String;
    use alloc::vec::Vec;

    use protocol::programs::{MAX_GIVEN_SHARES, MAX_GIVEN_TIME};

    use super::*;

    #[test]
    fn nobody_depends_on_a_later_one() {
        for (index, program) in Program::ALL.into_iter().enumerate() {
            for other in Program::ALL.into_iter().skip(index) {
                assert!(!program.needs(other), "{program:?} needs {other:?}");
                assert!(!program.waits_for(other), "{program:?} waits for {other:?}");
            }
        }
    }

    #[test]
    fn every_program_has_its_settings() {
        let table = built_in(1_280);
        for entry in table {
            let programs = Program::ALL.into_iter();
            let count = programs.filter(|one| one.file() == entry.name).count();
            // The drivers for USB share what one program would get.
            let expected = if entry.name == USB { 8 } else { entry.count };
            assert_eq!(count, usize::try_from(expected).unwrap(), "{entry:?}");
        }
        assert_eq!(table.iter().map(|one| one.count).sum::<u32>(), 22);
        let lowest = table.map(|one| one.lowest_time);
        assert_eq!(lowest, [1, 1, 1, 1, 1, 8, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1]);
    }

    #[test]
    fn a_program_uses_whomever_it_waits_for() {
        for program in Program::ALL {
            for other in Program::ALL {
                if program.waits_for(other) {
                    assert!(program.uses().contains(&other.file()), "{program:?}");
                }
            }
        }
    }

    /// The column "Time" of the page.
    #[test]
    fn the_time_is_all_that_init_can_give_away() {
        let table = built_in(1_280);
        let times = table.map(|one| one.time.unwrap_or(0));
        assert_eq!(
            times,
            [
                30, 30, 10, 60, 12, 20, 70, 20, 10, 30, 60, 25, 109, 2, 20, 10
            ]
        );
        let all = table.map(|one| one.time.unwrap_or(0) * u64::from(one.count));
        assert_eq!(all.iter().sum::<u64>(), MAX_GIVEN_TIME);
        // The two crates do not know each other.
        assert_eq!(settings::MAX_TIME, MAX_GIVEN_TIME);
        assert!(Program::ALL.len() <= MAX_GIVEN_SHARES);
    }

    #[test]
    fn every_server_has_a_higher_priority_than_its_clients() {
        let table = built_in(1_280);
        for client in &table {
            for server in table.iter().filter(|one| client.uses.contains(&one.name)) {
                assert!(server.priority > client.priority, "{client:?} {server:?}");
            }
            assert!(client.priority >= client.lowest_priority, "{client:?}");
        }
    }

    /// `stick` offers two services, and each has other clients.
    #[test]
    fn who_may_use_the_sticks() {
        for program in Program::ALL {
            let mut found = Vec::new();
            program.services(|name, permission| {
                let is_offer = permission == Permission::Offer;
                if ["stick", "usb-devices"].contains(&name.as_str()) {
                    found.push((String::from(name.as_str()), is_offer));
                }
            });
            let expected: &[(&str, bool)] = match program {
                Program::Stick => &[("stick", true), ("usb-devices", true)],
                Program::Usb(_) => &[("usb-devices", false)],
                Program::Files => &[("stick", false)],
                _ => &[],
            };
            let found: Vec<_> = found.iter().map(|(name, is)| (&**name, *is)).collect();
            assert_eq!(found, expected, "{program:?}");
        }
    }

    /// The rows of the programs for the network, and what the shells get to pass on.
    #[test]
    fn who_may_use_the_network() {
        let of_network = ["random", "network", "network-listen", "network-cards"];
        for program in Program::ALL {
            let mut found = Vec::new();
            let mut all = Vec::new();
            program.services(|name, permission| {
                let entry = (String::from(name.as_str()), permission == Permission::Offer);
                if of_network.contains(&name.as_str()) {
                    found.push(entry.clone());
                }
                all.push(entry);
            });
            let expected: &[(&str, bool)] = match program {
                Program::Random => &[("random", true)],
                Program::Net => &[
                    ("random", false),
                    ("network", true),
                    ("network-listen", true),
                    ("network-cards", true),
                ],
                Program::VirtioNet => &[("network-cards", false)],
                Program::Shell(_) => &[
                    ("random", false),
                    ("network-listen", false),
                    ("network", false),
                ],
                _ => &[],
            };
            let found: Vec<_> = found.iter().map(|(name, is)| (&**name, *is)).collect();
            assert_eq!(found, expected, "{program:?}");
            // `log`, and `clock` and `pci` where the table names them.
            let count = match program {
                Program::Random => 2,
                Program::Net => 6,
                Program::VirtioNet => 4,
                _ => continue,
            };
            assert_eq!(all.len(), count, "{all:?}");
        }
    }

    /// The row of `stick-disk`. It is the only program for disks that uses no device.
    #[test]
    fn what_stick_disk_may_use() {
        let services = |driver: Driver| {
            let mut found = Vec::new();
            driver.services(|name, permission| {
                found.push((String::from(name.as_str()), permission == Permission::Offer));
            });
            found
        };
        let own = |list: &[(&str, bool)]| -> Vec<_> {
            let list = list.iter();
            list.map(|(name, is)| (String::from(*name), *is)).collect()
        };
        let expected = [
            ("log", false),
            ("clock", false),
            ("disk", true),
            ("usb-disks", true),
        ];
        assert_eq!(services(Driver::Stick), own(&expected));
        let expected = own(&[
            ("log", false),
            ("clock", false),
            ("pci", false),
            ("disk", true),
        ]);
        for driver in [Driver::Virtio, Driver::Nvme] {
            assert_eq!(services(driver), expected);
        }
        assert_eq!(Driver::Stick.file(), "stick-disk");
    }

    /// `stick-disk` has no entry of its own. It has the priority of `stick`, so the rule for that one
    /// must also cover its servers and its clients, whatever the file says.
    #[test]
    fn stick_disk_has_a_lower_priority_than_its_servers() {
        let table = built_in(1_280);
        let mut texts = Vec::from([String::new()]);
        for name in ["log", "clock", "stick", "usb", "files", "disk"] {
            texts.extend((1..=61).map(|number| format!("{name}.priority = {number}")));
        }
        for text in texts {
            let read = settings::system(text.as_bytes(), &table, |_| {});
            let priority = |name| {
                let mut entries = read.iter();
                entries.find(|entry| entry.name == name).unwrap().priority
            };
            let own = priority("stick");
            for server in ["log", "clock"] {
                assert!(own < priority(server), "{text}");
            }
            for client in ["usb", "files"] {
                assert!(own > priority(client), "{text}");
            }
        }
    }

    /// The file in the image says what is built in. So nobody reads a wrong number there.
    #[test]
    fn the_file_in_the_image_changes_nothing() {
        let text = include_str!("../system.conf");
        let table = built_in(1_280);
        let entry = |name| table.iter().find(|entry| entry.name == name).unwrap();
        // Without its values, only the file counts.
        let empty = table.map(|entry| settings::Program {
            memory: Memory::Pages(1),
            time: None,
            ports: None,
            interrupts: if entry.name == USB {
                Interrupts::EMPTY_RANGE
            } else {
                Interrupts::default()
            },
            ..entry
        });
        let read = settings::system(text.as_bytes(), &empty, |mistake| panic!("{mistake:?}"));
        for program in read {
            if program.name == TERMINAL {
                assert_eq!(program.memory, Memory::Pages(1));
                assert_eq!(entry(TERMINAL).memory, Memory::Pages(2_368));
                assert!(text.contains("# terminal.memory = 2368\n"));
                assert_eq!(program.time, entry(TERMINAL).time);
            } else {
                assert_eq!(program, *entry(program.name));
            }
            let line = format!("\n{}.priority = {}\n", program.name, program.priority);
            assert!(text.contains(&line), "{line}");
        }
    }

    #[test]
    fn the_shares_are_a_whole() {
        let shares = built_in(1_280).map(|one| match one.memory {
            Memory::Pages(pages) => {
                assert!(pages > 0, "{one:?}");
                0
            }
            Memory::Share(share) => share.of(6_000) * u64::from(one.count),
        });
        assert_eq!(shares.iter().sum::<u64>(), 6_000);
    }
}
