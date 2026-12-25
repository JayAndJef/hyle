//! What `init` tells the server when it starts it.

use core::fmt;

use protocol::programs::PciArea;

/// The settings of the server.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Settings {
    /// Where the settings of the devices are. Without it, there are no devices.
    pub area: Option<PciArea>,
}

/// A word that is no setting. The server goes on without it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mistake<'a> {
    /// There is no setting with this name.
    Unknown(&'a str),
    /// The value makes no sense.
    WrongValue(&'a str),
}

impl fmt::Display for Mistake<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Unknown(word) => write!(f, "unknown setting `{word}`"),
            Self::WrongValue(word) => write!(f, "wrong value in `{word}`"),
        }
    }
}

impl Settings {
    /// Reads the words of the start page behind the name of the server. Passes each one that it
    /// ignores to `report`. If a setting comes twice, the last one with a value that makes sense
    /// counts.
    ///
    /// `area=` has what [`pci_area`](runtime::root::Root::pci_area) returns: the physical address,
    /// the number of the first bus, and how many buses there are. They are decimal, with a comma
    /// between two of them.
    ///
    /// # Examples
    /// ```
    /// use pci::Settings;
    ///
    /// let settings = Settings::read(["area=2952790016,0,256"], |mistake| panic!("{mistake}"));
    /// let area = settings.area.unwrap();
    /// assert_eq!(area.address.get(), 0xb000_0000);
    /// assert_eq!((area.first_bus, area.bus_count), (0, 256));
    /// ```
    pub fn read<'a>(
        words: impl IntoIterator<Item = &'a str>,
        mut report: impl FnMut(Mistake<'a>),
    ) -> Self {
        let mut settings = Self::default();
        for word in words {
            match word.split_once('=') {
                Some(("area", value)) => match read_area(value) {
                    Some(area) => settings.area = Some(area),
                    None => report(Mistake::WrongValue(word)),
                },
                _ => report(Mistake::Unknown(word)),
            }
        }
        settings
    }
}

/// Reads three decimal numbers with a comma between two of them.
fn read_area(value: &str) -> Option<PciArea> {
    let mut numbers = value.split(',').map(str::parse);
    let mut next = || numbers.next()?.ok();
    let words = [next()?, next()?, next()?];
    if numbers.next().is_some() {
        return None;
    }
    PciArea::from_words(words)
}
