//! The 256 colours of terminals, and the pixels of a screen.

use protocol::programs::{Colour, Screen};

/// Whether normal text is light or dark.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Colours {
    /// Light text on black, as the numbers of the colours say.
    #[default]
    Dark,
    /// Black text on white: colours 0 and 7 change places, and so do 8 and 15.
    Light,
}

impl Colours {
    /// Both choices.
    pub const ALL: [Self; 2] = [Self::Dark, Self::Light];

    /// Returns its name in the settings.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Dark => "dark",
            Self::Light => "light",
        }
    }

    /// Returns the colour that appears for this one.
    const fn shown(self, colour: u8) -> u8 {
        match (self, colour) {
            (Self::Light, 0) => 7,
            (Self::Light, 7) => 0,
            (Self::Light, 8) => 15,
            (Self::Light, 15) => 8,
            _ => colour,
        }
    }
}

/// How many colours there are.
const COUNT: usize = 256;

/// Red, green and blue of a colour.
type Mixture = [u8; 3];

/// The colours 0 to 15. Terminals on other systems differ a little here. These are the ones of
/// `xterm`.
const NAMED: [Mixture; 16] = [
    [0, 0, 0],
    [205, 0, 0],
    [0, 205, 0],
    [205, 205, 0],
    [0, 0, 238],
    [205, 0, 205],
    [0, 205, 205],
    [229, 229, 229],
    [127, 127, 127],
    [255, 0, 0],
    [0, 255, 0],
    [255, 255, 0],
    [92, 92, 255],
    [255, 0, 255],
    [0, 255, 255],
    [255, 255, 255],
];

/// The first colour of the cube.
const CUBE: u8 = 16;

/// The first grey.
const GREYS: u8 = 232;

/// The six steps of red, green and blue in the cube.
const STEPS: [u8; 6] = [0, 95, 135, 175, 215, 255];

/// Returns how much red, green and blue there is in a colour.
fn mixture(colour: u8) -> Mixture {
    if let Some(mixture) = NAMED.get(usize::from(colour)) {
        return *mixture;
    }
    if let Some(grey) = colour.checked_sub(GREYS) {
        // From 8 to 238.
        return [grey.saturating_mul(10).saturating_add(8); 3];
    }
    let place = colour.saturating_sub(CUBE);
    // Blue changes with every number, and red the least often.
    [place / 36, place / 6 % 6, place % 6]
        .map(|step| STEPS.get(usize::from(step)).copied().unwrap_or(0))
}

/// Moves a value from 0 to 255 to the bits of a pixel. The highest value sets all of them.
fn bits(value: u8, colour: Colour) -> u32 {
    let highest = 1_u64
        .checked_shl(u32::from(colour.size))
        .map_or(0, |end| end.saturating_sub(1));
    let scaled = (u64::from(value) * highest + 127) / 255;
    let bits = scaled.checked_shl(u32::from(colour.shift)).unwrap_or(0);
    // `Layout` has checked that the colour lies within the pixel.
    u32::try_from(bits).unwrap_or(0)
}

/// Every colour as a pixel of one screen.
#[derive(Debug)]
pub(crate) struct Pixels256([u32; COUNT]);

impl Pixels256 {
    /// Works all of them out, so that nobody has to do it for each character.
    pub(crate) fn new(screen: &Screen, colours: Colours) -> Self {
        let mut pixels = [0; COUNT];
        for (pixel, colour) in pixels.iter_mut().zip(0..=u8::MAX) {
            let [red, green, blue] = mixture(colours.shown(colour));
            *pixel = bits(red, screen.red) | bits(green, screen.green) | bits(blue, screen.blue);
        }
        Self(pixels)
    }

    /// Returns the pixel. Its lowest byte comes first in the memory of the screen.
    pub(crate) fn pixel(&self, colour: u8) -> u32 {
        self.0.get(usize::from(colour)).copied().unwrap_or(0)
    }
}
