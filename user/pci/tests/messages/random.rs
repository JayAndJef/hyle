//! Any mix of drivers that switch their device on, end, and are followed by others.

use proptest::prelude::*;

use super::*;

/// What happens.
#[derive(Clone, Copy, Debug)]
enum Step {
    /// The driver asks for messages in one of the two ways.
    SwitchOn(u64, u32),
    /// Somebody holds the messages back.
    HoldBack,
    /// The driver ends.
    End,
    /// `init` takes the device back, and gives it to the next driver.
    Next,
}

fn step() -> impl Strategy<Value = Step> {
    let address = prop_oneof![
        3 => Just(0),
        3 => (1..=u32::MAX >> 2).prop_map(|address| u64::from(address) << 2),
        2 => (1..=u64::MAX >> 2).prop_map(|address| address << 2),
        1 => any::<u64>(),
    ];
    let value = prop_oneof![2 => Just(0), 6 => 0..=0xffff_u32, 1 => any::<u32>()];
    prop_oneof![
        8 => (address, value).prop_map(|(address, value)| Step::SwitchOn(address, value)),
        1 => Just(Step::HoldBack),
        1 => Just(Step::End),
        2 => Just(Step::Next),
    ]
}

/// How the device sends messages.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Way {
    Off,
    Table,
    Message(u64, u32),
}

proptest! {
    #![proptest_config(ProptestConfig { cases: 400, failure_persistence: None, ..ProptestConfig::default() })]

    #[test]
    fn it_follows_a_simple_model(
        kind in prop::option::weighted(0.8, prop::sample::select(&KINDS[..])),
        has_table: bool,
        was_on: bool,
        steps in prop::collection::vec(step(), 0..40),
    ) {
        let root = StandIn::root();
        let world = World::with(&root, Device::new(kind, has_table, was_on));
        let mut driver = USB;
        // Whether the driver still runs, how its device sends, and whether that is held back.
        let (mut runs, mut way, mut is_held) = (true, Way::Off, false);
        for step in steps {
            match step {
                Step::SwitchOn(address, value) if runs => {
                    let is_high = u32::try_from(address).is_err();
                    let is_short = kind.is_some_and(|kind| !kind.is_long);
                    let value_is_wrong = value > 0xffff || (address == 0 && value != 0);
                    if is_high && is_short && value_is_wrong && address.is_multiple_of(4) {
                        // The page and the rule for decoding contradict each other here.
                        continue;
                    }
                    let expected = if !address.is_multiple_of(4) {
                        wrong(1)
                    } else if value_is_wrong {
                        wrong(2)
                    } else if address == 0 && !has_table || address != 0 && kind.is_none() {
                        NO_MESSAGES
                    } else if is_high && is_short {
                        wrong(1)
                    } else {
                        SUCCESS
                    };
                    let before = world.device().all();
                    world.allow(|allowed| allowed.push((address, value)));
                    let answer = world.ask(driver, SWITCH_ON, [address, value.into(), 0, 0]);
                    prop_assert_eq!(answer, expected);
                    if answer == SUCCESS {
                        is_held = false;
                        way = if address == 0 { Way::Table } else { Way::Message(address, value) };
                        world.allow(|allowed| { allowed.drain(..allowed.len() - 1); });
                    } else {
                        prop_assert_eq!(world.device().all(), before);
                        world.allow(|allowed| { allowed.pop(); });
                    }
                }
                Step::SwitchOn(..) => {}
                Step::HoldBack => {
                    world.paper.0.borrow_mut().get_mut(&PLACE).unwrap().hold_back();
                    is_held = true;
                }
                Step::End | Step::Next => {
                    if runs {
                        world.root.end(driver);
                        world.server.signal(1);
                    }
                    (runs, way) = (false, Way::Off);
                    if matches!(step, Step::Next) {
                        let answer = world.ask(INIT, TAKE_BACK, [PLACE.into(), 0, 0, 0]);
                        prop_assert_eq!(answer, SUCCESS);
                        world.allow(Vec::clear);
                        driver += 1;
                        world.hand_over(driver);
                        runs = true;
                    }
                }
            }
            let device = world.device();
            prop_assert_eq!(device.uses_ram(), way != Way::Off);
            prop_assert!(!device.uses_line());
            if !is_held {
                let message = match way {
                    Way::Message(address, value) => Some((address, value, 1)),
                    Way::Off | Way::Table => None,
                };
                prop_assert_eq!(device.message(), message);
                prop_assert_eq!(device.uses_table(), way == Way::Table);
            } else if !kind.is_some_and(|kind| kind.has_mask) && let Way::Message(..) = way {
                prop_assert!(device.message().is_some());
            }
        }
    }
}
