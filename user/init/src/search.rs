//! Which disk holds `/home`: the decisions of the section "The disk" in `docs/spec/init.md`.
//!
//! **Nothing here starts a program or asks anybody.** [`Finder`] hears of the devices and
//! returns a [`Search`]. That says with [`Search::step`] what to do next, and hears what has come
//! of it. So a test can go through every case without programs, and `init` can stop in the middle
//! of a search, start another program again, and go on. Only if `pci` ends, there must be a new
//! search.
//!
//! ```text
//! several disks:  look at each one ──► one fits, all others do not ──► serve ──► use it
//! one disk:       serve ──► use it
//!
//! after 0 or 2:            take back ──► the next disk
//! after any other end:     take back ──► reset ──► take back ──► the next disk
//! never started:           the next disk
//! ```
//!
//! **Nothing is tried twice,** so a search ends after at most four runs of a driver for each
//! disk, whatever they do.
//!
//! # Examples
//! ```
//! use init::plan::Driver;
//! use init::search::{End, Finder, How, Step};
//! use partitions::Id;
//! use protocol::pci::{Device, Place};
//! use settings::DiskPartition;
//!
//! // Hyle has started from a disk with this number, and there is one NVMe disk.
//! let id = Id::parse("5d1c0a2e-0000-4000-8000-000000000000").unwrap();
//! let place = Place(0x100);
//! let mut finder = Finder::new(DiskPartition::NotSet, Some(id), true);
//! finder.add(&Device { place, maker: 0x144d, model: 0xa808, class: 0x01_0802 });
//! let mut search = finder.finish();
//! assert_eq!(search.setting().unwrap(), format!("boot-disk={id}"));
//!
//! assert_eq!(search.step(), Step::Run { place, how: How::Serve });
//! search.run_ended(End::Serves, true);
//! assert_eq!(search.step(), Step::Use { place, driver: Driver::Nvme });
//! ```

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use core::fmt;

use partitions::Id;
use protocol::pci::{Device, Place};
use settings::DiskPartition;

use crate::plan::Driver;

/// The maker of all virtio devices.
const VIRTIO: u16 = 0x1af4;

/// The models that are disks. The second one can also speak the older form of virtio.
const VIRTIO_DISKS: [u16; 2] = [0x1042, 0x1001];

/// The class of all NVMe disks.
const NVME: u32 = 0x01_0802;

/// The code with which `nvme` ends after `look=yes` if the disk has a partition for Hyle, and
/// each driver after a reset that has worked.
const SUCCESS: u64 = 0;

/// The code with which `nvme` ends if it has found nothing for Hyle, or cannot use the disk. It
/// has reset the disk before.
pub const NOT_FOR_HYLE: u64 = 2;

/// Why no disk is used.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Reason {
    /// There is a mistake in `disk.partition`.
    WrongSetting,
    /// There is no virtio disk, and no NVMe disk either.
    NoVirtio,
    /// `disk.partition` names a partition, but there is no NVMe disk.
    NoNvme,
    /// There are only NVMe disks, but the bootloader does not know the disk.
    UnknownDisk,
    /// There are only NVMe disks, but `system.conf` cannot be read. It could name another one.
    UnknownSetting,
    /// The archive does not have the driver for NVMe disks.
    NoDriver,
    /// No NVMe disk has a partition for Hyle.
    NoneFits,
    /// Nobody knows what is on one of the NVMe disks. It could be the original, and another one
    /// that fits its backup.
    Unreadable,
    /// Several NVMe disks fit, so one can be a copy of the other.
    SeveralFit,
}

impl fmt::Display for Reason {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(match self {
            Self::WrongSetting => "disk.partition is wrong",
            Self::NoVirtio => "there is no virtio disk",
            Self::NoNvme => "there is no NVMe disk",
            Self::UnknownDisk => "nobody knows from which disk Hyle has started",
            Self::UnknownSetting => "system.conf could name a partition, but cannot be read",
            Self::NoDriver => "the archive has no driver for NVMe disks",
            Self::NoneFits => "no NVMe disk has a partition that Hyle can use",
            Self::Unreadable => "nobody knows what is on one of the NVMe disks",
            Self::SeveralFit => "several NVMe disks have the partition for Hyle",
        })
    }
}

/// Which disks can be meant, before all devices are known.
#[derive(Clone, Debug)]
pub struct Finder {
    /// `disk.partition` in `system.conf`.
    setting: DiskPartition,
    /// The number of the disk from which Hyle has started, if somebody knows it.
    boot_disk: Option<Id>,
    /// Whether the archive has the driver for NVMe disks.
    has_nvme: bool,
    /// The first virtio disk, if that kind counts.
    virtio: Option<Place>,
    /// All NVMe disks so far.
    nvme: Vec<Place>,
}

impl Finder {
    /// Knows no device yet.
    #[must_use]
    pub const fn new(setting: DiskPartition, boot_disk: Option<Id>, has_nvme: bool) -> Self {
        Self {
            setting,
            boot_disk,
            has_nvme,
            virtio: None,
            nvme: Vec::new(),
        }
    }

    /// Returns whether more devices change nothing.
    #[must_use]
    pub const fn is_done(&self) -> bool {
        self.virtio.is_some() || matches!(self.setting, DiskPartition::Wrong)
    }

    /// Looks at the next device. They must come in the order of their places.
    pub fn add(&mut self, device: &Device) {
        if self.is_done() {
            return;
        }
        let is_virtio = device.maker == VIRTIO && VIRTIO_DISKS.contains(&device.model);
        let is_named = matches!(self.setting, DiskPartition::Is(_));
        if is_virtio && !is_named {
            self.virtio = Some(device.place);
        } else if device.class == NVME {
            self.nvme.push(device.place);
        }
    }

    /// Decides which disks are tried. The first rule that fits counts.
    #[must_use]
    pub fn finish(self) -> Search {
        let nothing = |reason| Search {
            setting: None,
            state: State::Nothing(reason),
        };
        let (setting, id) = match (self.setting, self.virtio, self.boot_disk) {
            (DiskPartition::Wrong, ..) => return nothing(Reason::WrongSetting),
            (DiskPartition::Is(id), ..) => ("partition", id),
            (_, Some(place), _) => {
                return Search {
                    setting: None,
                    state: State::Use(place, Driver::Virtio),
                };
            }
            (_, None, _) if self.nvme.is_empty() => return nothing(Reason::NoVirtio),
            (DiskPartition::Unknown, ..) => return nothing(Reason::UnknownSetting),
            (DiskPartition::NotSet, None, Some(id)) => ("boot-disk", id),
            (DiskPartition::NotSet, None, None) => return nothing(Reason::UnknownDisk),
        };
        let Some(first) = self.nvme.first() else {
            return nothing(Reason::NoNvme);
        };
        if !self.has_nvme {
            return nothing(Reason::NoDriver);
        }
        let how = if self.nvme.len() == 1 {
            How::Serve
        } else {
            How::Look
        };
        Search {
            setting: Some(format!("{setting}={id}")),
            state: State::Try(Try {
                place: *first,
                how,
                stage: Stage::Run,
                left: self.nvme.into_iter().skip(1).collect(),
                fitting: Vec::new(),
                is_certain: true,
            }),
        }
    }
}

/// Returns the setting that tells `stick-disk` which partition is meant, if a stick can hold `/home`.
/// `reason` is why no other disk is used.
///
/// An NVMe disk that has not said what is on it could be the right one. So a stick counts only if
/// there is none, or if none of them fits for certain.
///
/// # Examples
/// ```
/// use init::search::{Reason, stick_setting};
/// use partitions::Id;
/// use settings::DiskPartition;
///
/// let id = Id::parse("5d1c0a2e-0000-4000-8000-000000000000").unwrap();
/// let find = |reason| stick_setting(DiskPartition::NotSet, Some(id), reason);
/// assert_eq!(find(Reason::NoneFits).unwrap(), format!("boot-disk={id}"));
/// assert_eq!(find(Reason::Unreadable), None);
/// ```
#[must_use]
pub fn stick_setting(
    setting: DiskPartition,
    boot_disk: Option<Id>,
    reason: Reason,
) -> Option<String> {
    match reason {
        Reason::NoVirtio | Reason::NoNvme | Reason::NoneFits => {}
        Reason::WrongSetting
        | Reason::UnknownDisk
        | Reason::UnknownSetting
        | Reason::NoDriver
        | Reason::Unreadable
        | Reason::SeveralFit => return None,
    }
    match setting {
        DiskPartition::Is(id) => Some(format!("partition={id}")),
        DiskPartition::NotSet => boot_disk.map(|id| format!("boot-disk={id}")),
        DiskPartition::Wrong | DiskPartition::Unknown => None,
    }
}

/// What a driver is started for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum How {
    /// To say whether the disk has a partition for Hyle, with `look=yes`.
    Look,
    /// To serve.
    Serve,
    /// Only to reset the disk, with `reset=yes`.
    Reset,
}

/// What to do next.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Step {
    /// Start `nvme` for this disk, wait for 30 seconds at most, and call [`Search::run_ended`].
    /// No driver may be left then, unless it serves.
    Run {
        /// Where the disk is.
        place: Place,
        /// What for.
        how: How,
    },
    /// Call `take_back` at `pci`, and then [`Search::taken_back`].
    TakeBack {
        /// Where the disk is.
        place: Place,
        /// Whether to call `device_is_off` too, for each driver that this disk has had.
        is_off: bool,
    },
    /// The search is over. This is the disk from now on, until the computer stops.
    Use {
        /// Where the disk is.
        place: Place,
        /// Its driver. For [`Driver::Nvme`], it serves already.
        driver: Driver,
    },
    /// The search is over, and files are in RAM.
    Nothing(Reason),
}

/// How a driver has ended that was started for a [`Step::Run`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum End {
    /// It has never run, because it could not get the device or something else.
    NotStarted,
    /// It offers the service `disk`. Only for [`How::Serve`].
    Serves,
    /// It has ended with this code.
    Ended(u64),
    /// It has crashed, or was stopped because it did nothing for too long.
    Failed,
}

/// The search for the disk.
#[derive(Clone, Debug)]
pub struct Search {
    /// What `nvme` must know about the partition.
    setting: Option<String>,
    /// How far it is.
    state: State,
}

/// How far a search is.
#[derive(Clone, Debug)]
enum State {
    /// It goes on.
    Try(Try),
    /// It has found a disk.
    Use(Place, Driver),
    /// It has found none.
    Nothing(Reason),
}

/// One disk that is tried, and what is known about the others.
#[derive(Clone, Debug)]
struct Try {
    /// Where the disk is.
    place: Place,
    /// Whether this is only a look. Never [`How::Reset`].
    how: How,
    /// What happens with it at the moment.
    stage: Stage,
    /// The disks after it, at which nobody has looked yet.
    left: Vec<Place>,
    /// The disks before it that have a partition for Hyle.
    fitting: Vec<Place>,
    /// Whether somebody knows of every disk before it, and of this one if its driver has ended,
    /// whether it fits.
    is_certain: bool,
}

/// What happens with a disk.
#[derive(Clone, Copy, Debug)]
enum Stage {
    /// Its driver runs, to look or to serve.
    Run,
    /// The driver has failed, and must lose the device.
    BeforeReset,
    /// The driver runs only to reset the disk.
    Reset,
    /// The last driver must lose the device.
    Last {
        /// Whether the RAM of all its drivers can be used again.
        is_off: bool,
    },
}

impl Search {
    /// Returns the setting that says which partition is meant, for the start page of `nvme`.
    /// There is none for a virtio disk.
    #[must_use]
    pub fn setting(&self) -> Option<&str> {
        self.setting.as_deref()
    }

    /// Returns what to do next. The answer stays the same until somebody says what has come of
    /// it.
    #[must_use]
    pub const fn step(&self) -> Step {
        match &self.state {
            State::Try(one) => {
                let place = one.place;
                match one.stage {
                    Stage::Run => Step::Run {
                        place,
                        how: one.how,
                    },
                    Stage::BeforeReset => Step::TakeBack {
                        place,
                        is_off: false,
                    },
                    Stage::Reset => Step::Run {
                        place,
                        how: How::Reset,
                    },
                    Stage::Last { is_off } => Step::TakeBack { place, is_off },
                }
            }
            State::Use(place, driver) => Step::Use {
                place: *place,
                driver: *driver,
            },
            State::Nothing(reason) => Step::Nothing(*reason),
        }
    }

    /// Says how the driver of the last [`Step::Run`] has ended. `is_limited` is whether an IOMMU
    /// limits the disk. After any other step, this changes nothing.
    pub fn run_ended(&mut self, end: End, is_limited: bool) {
        let State::Try(one) = &mut self.state else {
            return;
        };
        if matches!(one.stage, Stage::Run) {
            one.is_certain &= match end {
                End::Ended(NOT_FOR_HYLE) | End::Serves => true,
                End::Ended(SUCCESS) => one.how == How::Look,
                _ => false,
            };
        }
        match (one.stage, end) {
            (Stage::Run, End::Serves) if one.how == How::Serve => {
                self.state = State::Use(one.place, Driver::Nvme);
            }
            (Stage::Run, End::NotStarted) => self.go_on(),
            (Stage::Run, End::Ended(SUCCESS)) if one.how == How::Look => {
                one.fitting.push(one.place);
                one.stage = Stage::Last { is_off: true };
            }
            // It has reset the disk itself.
            (Stage::Run, End::Ended(NOT_FOR_HYLE)) => one.stage = Stage::Last { is_off: true },
            (Stage::Run, _) => one.stage = Stage::BeforeReset,
            (Stage::Reset, end) => {
                // With an IOMMU, the RAM is free already.
                let is_off = end == End::Ended(SUCCESS) || is_limited;
                one.stage = Stage::Last { is_off };
            }
            (Stage::BeforeReset | Stage::Last { .. }, _) => {}
        }
    }

    /// Says that the last [`Step::TakeBack`] is done. After any other step, this changes nothing.
    pub fn taken_back(&mut self) {
        let State::Try(one) = &mut self.state else {
            return;
        };
        match one.stage {
            Stage::BeforeReset => one.stage = Stage::Reset,
            Stage::Last { .. } => self.go_on(),
            Stage::Run | Stage::Reset => {}
        }
    }

    /// Goes on with the next disk. After a look at all of them, that is the one that fits, if all
    /// others certainly do not.
    fn go_on(&mut self) {
        let State::Try(one) = &mut self.state else {
            return;
        };
        one.stage = Stage::Run;
        if one.how == How::Look && !one.left.is_empty() {
            one.place = one.left.remove(0);
            return;
        }
        // Only a look finds one that fits.
        self.state = match (one.how, one.fitting.as_slice()) {
            (How::Look, [_, _, ..]) => State::Nothing(Reason::SeveralFit),
            _ if !one.is_certain => State::Nothing(Reason::Unreadable),
            (How::Look, [place]) => {
                one.place = *place;
                one.how = How::Serve;
                return;
            }
            _ => State::Nothing(Reason::NoneFits),
        };
    }
}
