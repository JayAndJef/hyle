//! From the reports of a keyboard to keys that are pressed and let go ("Keyboards" in
//! `docs/spec/usb.md`).

/// How many bytes of a report count (appendix B.1 of HID 1.11).
pub(crate) const REPORT: usize = 8;

/// The usage of the first of the eight keys that have a bit: the left Ctrl.
const FIRST_MODIFIER: u8 = 0xe0;

/// The number that a keyboard sends six times if too many keys are held down
/// (`ErrorRollOver`).
const TOO_MANY: u8 = 1;
/// The last number that stands for no key.
const LAST_ERROR: u8 = 3;

/// A key that was pressed or let go.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Change {
    /// Its number in the "HID Usage Tables", page 7.
    pub(crate) usage: u8,
    /// Whether it was pressed.
    pub(crate) is_down: bool,
}

/// The keys of a keyboard that are held down.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Keys {
    /// The eight keys with a bit.
    pub(crate) modifiers: u8,
    /// The others. 0 stands for none.
    others: [u8; 6],
}

impl Keys {
    /// Reads a report. These are the keys that were held down before.
    pub(crate) fn after(self, report: [u8; REPORT]) -> Self {
        let [modifiers, _, others @ ..] = report;
        if others == [TOO_MANY; 6] {
            return Self { modifiers, ..self };
        }
        let mut keys = Self {
            modifiers,
            ..Self::default()
        };
        for (place, usage) in others.into_iter().enumerate() {
            let is_twice = others.iter().take(place).any(|other| *other == usage);
            if let Some(key) = keys.others.get_mut(place)
                && usage > LAST_ERROR
                && !is_twice
            {
                *key = usage;
            }
        }
        keys
    }

    /// Returns what has changed from these keys to the new ones, in the order in which the
    /// keyboard server must hear of it.
    pub(crate) fn changes(self, new: Self) -> impl Iterator<Item = Change> {
        let is_in = |keys: Self, usage: u8| keys.others.contains(&usage);
        let gone = self.others.into_iter();
        let gone = gone.filter(move |usage| *usage != 0 && !is_in(new, *usage));
        let gone = gone.chain(modifiers(self.modifiers & !new.modifiers));
        let come = new.others.into_iter();
        let come = come.filter(move |usage| *usage != 0 && !is_in(self, *usage));
        let come = modifiers(new.modifiers & !self.modifiers).chain(come);
        let change = |is_down| move |usage| Change { usage, is_down };
        gone.map(change(false)).chain(come.map(change(true)))
    }
}

/// Returns the numbers of the keys with these bits.
pub(crate) fn modifiers(bits: u8) -> impl Iterator<Item = u8> {
    (0..8)
        .filter(move |bit| bits >> bit & 1 != 0)
        .map(|bit| FIRST_MODIFIER + bit)
}

/// Returns the bit of a key that has one, or 0.
pub(crate) fn modifier_bit(usage: u8) -> u8 {
    let bit = usage.checked_sub(FIRST_MODIFIER);
    bit.and_then(|bit| 1_u8.checked_shl(bit.into()))
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Sends the reports one after another, and returns the changes of the last one.
    fn last(reports: &[[u8; 8]]) -> Vec<(u8, bool)> {
        let mut keys = Keys::default();
        let mut changes = Vec::new();
        for report in reports {
            let new = keys.after(*report);
            changes = keys
                .changes(new)
                .map(|change| (change.usage, change.is_down))
                .collect();
            keys = new;
        }
        changes
    }

    #[test]
    fn the_example_of_the_specification() {
        let shift = [2, 0, 0, 0, 0, 0, 0, 0];
        let both = [2, 0, 4, 0, 0, 0, 0, 0];
        assert_eq!(last(&[shift]), [(0xe1, true)]);
        assert_eq!(last(&[shift, both]), [(0x04, true)]);
        assert_eq!(last(&[shift, both, both]), []);
        assert_eq!(last(&[shift, both, [0; 8]]), [(0x04, false), (0xe1, false)]);
    }

    #[test]
    fn keys_go_before_others_come() {
        let first = [0x81, 0, 4, 5, 6, 0, 0, 0];
        let second = [0x42, 0, 9, 6, 8, 0, 0, 0];
        let expected = [
            (4, false),
            (5, false),
            (0xe0, false),
            (0xe7, false),
            (0xe1, true),
            (0xe6, true),
            (9, true),
            (8, true),
        ];
        assert_eq!(last(&[first, second]), expected);
    }

    #[test]
    fn a_key_counts_once() {
        assert_eq!(last(&[[0, 0, 4, 4, 5, 4, 5, 4]]), [(4, true), (5, true)]);
    }

    #[test]
    fn too_many_keys_change_only_the_modifiers() {
        let many = [1, 0, 1, 1, 1, 1, 1, 1];
        assert_eq!(last(&[[0, 0, 4, 5, 0, 0, 0, 0], many]), [(0xe0, true)]);
        let after = [0, 0, 5, 0, 0, 0, 0, 0];
        let changes = last(&[[0, 0, 4, 5, 0, 0, 0, 0], many, after]);
        assert_eq!(changes, [(4, false), (0xe0, false)]);
    }

    #[test]
    fn errors_are_no_keys() {
        assert_eq!(last(&[[0, 9, 0, 1, 2, 3, 4, 0]]), [(4, true)]);
        assert_eq!(last(&[[0, 0, 2, 2, 2, 2, 2, 2]]), []);
    }

    #[test]
    fn a_modifier_has_a_bit() {
        assert_eq!(modifier_bit(0xe1), 2);
        assert_eq!(modifier_bit(0xe7), 0x80);
        assert_eq!([0, 4, 0xdf, 0xe8, 0xff].map(modifier_bit), [0; 5]);
    }
}
