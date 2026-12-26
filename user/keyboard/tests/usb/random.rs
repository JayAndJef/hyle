//! Any mix of drivers, a PS/2 keyboard and ends, compared with a model that knows only what is
//! held down on each keyboard.

use std::collections::{BTreeMap, BTreeSet};

use proptest::prelude::*;
use protocol::Error;
use protocol::keyboard::MAX_KEYS;

use super::same::bytes;
use super::*;

/// What happens. The first number says which keyboard is meant: 0 is the PS/2 keyboard, and all
/// others are drivers.
#[derive(Clone, Debug)]
enum Step {
    /// A key is pressed or let go. The second number chooses it.
    Key(u64, usize, bool),
    /// A driver ends, and a new one can come.
    End(u64),
    /// Two end at once.
    EndBoth(u64, u64),
    /// The screen server asks for all keys.
    Read,
}

/// The keys of the test, with what they give without and with Shift on an American keyboard. 0
/// stands for nothing.
const KEYS: [(u8, u64, u64); 16] = [
    (LEFT_SHIFT, 0, 0),
    (RIGHT_SHIFT, 0, 0),
    (LEFT_CTRL, 0, 0),
    (RIGHT_CTRL, 0, 0),
    (LEFT_ALT, 0, 0),
    (RIGHT_ALT, 0, 0),
    (LEFT_WINDOWS, 0, 0),
    (CAPS_LOCK, 0, 0),
    (0x53, 0, 0),
    (A, 'a' as u64, 'A' as u64),
    (0x1d, 'z' as u64, 'Z' as u64),
    (0x1e, '1' as u64, '!' as u64),
    (0x64, 0, 0),
    (0x52, 0x11_0001, 0x11_0001),
    (0x5f, '7' as u64, '7' as u64),
    (0x28, 10, 10),
];

/// One keyboard of the model.
#[derive(Clone, Debug, Default)]
struct Keyboard {
    held: BTreeSet<u8>,
    is_locked: bool,
}

impl Keyboard {
    /// Presses a key or lets it go, and returns what it gives.
    fn key(&mut self, choice: usize, is_down: bool) -> Option<u64> {
        let (usage, plain, shifted) = KEYS[choice];
        if !is_down {
            self.held.remove(&usage);
            return None;
        }
        if self.held.insert(usage) && usage == CAPS_LOCK {
            self.is_locked = !self.is_locked;
        }
        let holds = |usages: [u8; 2]| usages.iter().any(|usage| self.held.contains(usage));
        let shift = holds([LEFT_SHIFT, RIGHT_SHIFT]);
        let is_letter = (97..=122).contains(&plain);
        let mut key = if shift == (is_letter && self.is_locked) {
            plain
        } else {
            shifted
        };
        for (is_held, bit) in [
            (shift, SHIFT),
            (holds([LEFT_CTRL, RIGHT_CTRL]), CTRL),
            (holds([LEFT_ALT, RIGHT_ALT]), ALT),
        ] {
            key |= if is_held { bit } else { 0 };
        }
        (plain != 0).then_some(key)
    }
}

fn step() -> impl Strategy<Value = Step> {
    let key = (0..11_u64, 0..KEYS.len(), prop::bool::weighted(0.6));
    prop_oneof![
        24 => key.prop_map(|(keyboard, key, is_down)| Step::Key(keyboard, key, is_down)),
        2 => (1..11_u64).prop_map(Step::End),
        1 => (1..11_u64, 1..11_u64).prop_map(|(first, second)| Step::EndBoth(first, second)),
        1 => Just(Step::Read),
    ]
}

proptest! {
    #![proptest_config(ProptestConfig { cases: 300, failure_persistence: None, ..ProptestConfig::default() })]

    #[test]
    fn it_follows_a_simple_model(steps in prop::collection::vec(step(), 0..200)) {
        let root = StandIn::root();
        let world = World::new(&root, Layout::Us, true);
        world.listen();
        let mut old = Keyboard::default();
        // The drivers that the server remembers, by their numbers as programs.
        let mut known: BTreeMap<u64, Keyboard> = BTreeMap::new();
        // How often each driver has started. A number is never used again.
        let mut starts = [0; 11];
        let program = |starts: &[u64; 11], driver: u64| {
            USB + 11 * starts[usize::try_from(driver).unwrap()] + driver
        };
        let mut queue = Vec::new();
        for step in steps {
            match step {
                Step::Key(keyboard, choice, is_down) => {
                    let usage = KEYS[choice].0;
                    let key = if keyboard == 0 {
                        world.send(&bytes(usage, is_down));
                        old.key(choice, is_down)
                    } else {
                        let driver = program(&starts, keyboard);
                        let has_place = known.contains_key(&driver) || known.len() < 8;
                        let expected = if has_place {
                            Ok(())
                        } else {
                            Err(Failure::Error(Error::LimitReached))
                        };
                        prop_assert_eq!(world.key(driver, usage, is_down), expected);
                        if !has_place {
                            continue;
                        }
                        known.entry(driver).or_default().key(choice, is_down)
                    };
                    queue.extend(key.filter(|_| queue.len() < MAX_KEYS));
                }
                Step::End(first) => {
                    let driver = program(&starts, first);
                    world.end(&[driver]);
                    known.remove(&driver);
                    starts[usize::try_from(first).unwrap()] += 1;
                }
                Step::EndBoth(first, second) => {
                    let both = [program(&starts, first), program(&starts, second)];
                    let count = if first == second { 1 } else { 2 };
                    world.end(&both[..count]);
                    for (driver, number) in both.iter().zip([first, second]).take(count) {
                        known.remove(driver);
                        starts[usize::try_from(number).unwrap()] += 1;
                    }
                }
                Step::Read => {
                    prop_assert_eq!(world.keys(), std::mem::take(&mut queue));
                }
            }
        }
        prop_assert_eq!(world.keys(), queue);
    }
}
