//! The setting `disk.partition`, whose mistakes count.

use partitions::Id;

use crate::lines::{split, text};

/// The name of the setting.
pub(crate) const NAME: &str = "disk.partition";

/// Which partition `system.conf` names for `/home`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DiskPartition {
    /// The file says nothing about it.
    NotSet,
    /// The one with this number.
    Is(Id),
    /// There is a mistake, or two lines name different partitions. Hyle must not use any disk
    /// then. Otherwise, a typing mistake would lead to a disk that the user has not chosen.
    Wrong,
    /// The file is too long or not UTF-8, so all of it is ignored. Nobody knows whether it names a
    /// partition. Hyle must not use an NVMe disk then.
    Unknown,
}

/// Reads `disk.partition` from `system.conf`. [`system()`](crate::system()) reports its mistakes.
///
/// Every line that begins with this name counts, also if it lacks the `=`, is too long, or has
/// more behind the name. Nobody can say what was meant there.
///
/// # Examples
/// ```
/// use settings::{DiskPartition, disk_partition};
///
/// let file = b"disk.partition = 1b4e28ba-2fa1-41d2-883f-0016d3cca427";
/// let id = partitions::Id::parse("1b4e28ba-2fa1-41d2-883f-0016d3cca427").unwrap();
/// assert_eq!(disk_partition(file), DiskPartition::Is(id));
/// assert_eq!(disk_partition(b"disk.partition = 1b4e28ba"), DiskPartition::Wrong);
/// assert_eq!(disk_partition(b"disk.priority = 54"), DiskPartition::NotSet);
/// ```
#[must_use]
pub fn disk_partition(file: &[u8]) -> DiskPartition {
    let Ok(text) = text(file) else {
        return DiskPartition::Unknown;
    };
    let mut found = DiskPartition::NotSet;
    for line in text.split('\n') {
        // Some editors write a mark of the byte order first. Then the name is not right either.
        let start = line.trim_start_matches('\u{feff}').trim_start();
        let start = start.get(..NAME.len());
        if !start.is_some_and(|start| start.eq_ignore_ascii_case(NAME)) {
            continue;
        }
        let id = match split(line) {
            Ok(Some((NAME, value))) => Id::parse(value),
            _ => None,
        };
        found = match (found, id) {
            (DiskPartition::NotSet, Some(id)) => DiskPartition::Is(id),
            (DiskPartition::Is(other), Some(id)) if other == id => found,
            _ => DiskPartition::Wrong,
        };
    }
    found
}
