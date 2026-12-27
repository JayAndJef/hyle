//! Random bytes, which must not stop the server: as messages, as output and as keys.
//!
//! A panic of the server ends the test, and so does a `draw` outside of the screen. Afterwards the
//! server must still work.

use proptest::collection::vec;
use proptest::prelude::*;
use proptest::sample::select;
use protocol::keyboard::Key;
use protocol::terminal::Way;
use protocol::{Error, Message, ProgramNumber};
use runtime::stand_in::StandIn;

use crate::common::{BUFFER, INIT, SHELL, UP, USUAL, World, ctrl};

/// What happens in the random test.
#[derive(Clone, Debug)]
enum Step {
    /// A program sends any message. The last number says whether it has a capability, and which
    /// one.
    Send(u64, u64, [u64; 4], u8),
    /// A program that may print does so.
    Print(u64, Vec<u8>),
    /// Somebody presses keys.
    Press(Vec<Key>),
    /// A program ends.
    End(u64),
    /// The server is signalled with these bits.
    Signal(u64),
}

/// The programs. The first tools are admitted, and the last program is a stranger.
fn program() -> impl Strategy<Value = u64> {
    select(vec![INIT, SHELL, SHELL, 31, 31, 32, 40])
}

/// A label that is mostly one of the two protocols.
fn label() -> impl Strategy<Value = u64> {
    let own = (0_u64..32).prop_map(|operation| 0x7_0000 + operation);
    let streams = (0_u64..32).prop_map(|operation| 0x5_0000 + operation);
    prop_oneof![8 => own, 8 => streams, 1 => any::<u64>()]
}

/// A word that is mostly small, or near a limit.
fn word() -> impl Strategy<Value = u64> {
    prop_oneof![
        6 => 0_u64..4,
        2 => select(vec![SHELL, 31, 32, 40]),
        2 => BUFFER - 1..BUFFER + 2,
        1 => select(vec![ProgramNumber::MAX, ProgramNumber::MAX + 1]),
        1 => any::<u64>(),
    ]
}

/// Four words, of which the last ones are mostly 0, as they must be.
fn words() -> impl Strategy<Value = [u64; 4]> {
    (word(), word(), word(), 0_u8..16).prop_map(|(first, second, third, mask)| match mask {
        0 => [first, second, third, third],
        1..=5 => [first, 0, 0, 0],
        6..=8 => [0; 4],
        _ => [first, second, 0, 0],
    })
}

/// Bytes that often look like an escape code.
fn bytes() -> impl Strategy<Value = Vec<u8>> {
    let numbers = select(b"0123456789;;??".to_vec());
    let letters = select(b"ABCDEFGdHfJKLMPSTXmhlrsun@c78]\\q ".to_vec());
    let one = prop_oneof![
        3 => Just(b"\x1b".to_vec()),
        6 => Just(b"\x1b[".to_vec()),
        6 => numbers.prop_map(|byte| vec![byte]),
        6 => letters.prop_map(|byte| vec![byte]),
        2 => (0_u8..32).prop_map(|byte| vec![byte]),
        6 => any::<u8>().prop_map(|byte| vec![byte]),
        3 => select(vec![
            "\u{1b}[?1049h",
            "\u{1b}[?1049l",
            "\u{1b}[99999999999999999999A",
            "\u{1b}[?7l",
            "\u{1b}[2;3r",
            "\u{1b}[6n",
            "🦀",
            "漢漢漢",
        ])
            .prop_map(|text| text.into()),
        1 => (any::<u16>(), any::<u16>())
            .prop_map(|(row, column)| format!("\u{1b}[{row};{column}H").into()),
    ];
    vec(one, 1..60).prop_map(|parts| parts.concat())
}

/// Every key that has a number, and more often one with a meaning.
fn any_key() -> impl Strategy<Value = Key> {
    let with_meaning = select(vec![
        8,
        9,
        10,
        27,
        0x1_0011_0007,
        0x1_0011_0008,
        0x2_0000_0063,
        0x2_0000_0064,
        0x2_0000_005c,
        0x2_0000_0068,
        0x2_0000_0075,
        0x2_0000_0077,
    ]);
    let special = (0x11_0001_u64..0x11_001d, 0_u64..8);
    let character = (0_u64..0x11_0000, 0_u64..8);
    let number = prop_oneof![
        6 => with_meaning,
        2 => special.prop_map(|(code, held)| code | (held << 32)),
        2 => character.prop_map(|(code, held)| code | (held << 32)),
        4 => 32_u64..127,
    ];
    number.prop_filter_map("no key", Key::from_number)
}

/// Any step.
fn step() -> impl Strategy<Value = Step> {
    prop_oneof![
        10 => (program(), label(), words(), any::<u8>())
            .prop_map(|(program, label, words, extra)| Step::Send(program, label, words, extra)),
        6 => (select(vec![SHELL, 31, 32]), bytes())
            .prop_map(|(program, bytes)| Step::Print(program, bytes)),
        6 => vec(any_key(), 1..20).prop_map(Step::Press),
        // Any mode, also from somebody who may not choose one.
        3 => (program(), 0_u64..17).prop_map(|(program, mode)| {
            Step::Send(program, 0x7_0016, [mode, 5, 0, 0], u8::MAX)
        }),
        1 => select(vec![SHELL, 31, 32, 40]).prop_map(Step::End),
        1 => any::<u64>().prop_map(Step::Signal),
    ]
}

/// The sizes of the screen, from a single cell on.
fn size() -> impl Strategy<Value = (u64, u64)> {
    prop_oneof![
        1 => Just((1, 1)),
        2 => (1_u64..4, 1_u64..4),
        2 => (1_u64..30, 1_u64..8),
        1 => Just((1, 20)),
        1 => Just((20, 1)),
    ]
}

/// Returns a message of a client. Some have a capability.
fn message(world: &World<'_>, label: u64, words: [u64; 4], extra: u8) -> Message {
    let capability = match extra {
        0..60 => Some(world.server.notification()),
        60..80 => Some(world.server.capability()),
        _ => None,
    };
    Message {
        label,
        words,
        capability,
    }
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(192))]

    #[test]
    fn nothing_stops_the_server((columns, rows) in size(), steps in vec(step(), 1..50)) {
        let root = StandIn::root();
        let world = World::new(&root, columns, rows);
        let shell = world.shell();
        let tools = [world.tool(31), world.tool(32)];
        let programs = [&shell, &tools[0], &tools[1]];
        for program in programs {
            program.buffer();
        }
        for step in steps {
            match step {
                Step::Send(program, label, words, extra) => {
                    let message = message(&world, label, words, extra);
                    if let Some(answer) = world.server.message(program, message) {
                        prop_assert!(answer.capability.is_none());
                        // The errors that the two protocols have.
                        let is_right = answer.label == 0 || Error::decode(&answer)
                            .is_some_and(|error| !matches!(error, Error::Other(_)));
                        prop_assert!(is_right, "{:?}", answer);
                    } else {
                        // Only `read` waits.
                        prop_assert_eq!(label, 0x5_0010);
                    }
                }
                Step::Print(program, bytes) => {
                    let mut programs = programs.into_iter();
                    let program = programs.find(|one| one.number == program).unwrap();
                    program.buffer().write(0, &bytes).unwrap();
                    let words = [2, bytes.len() as u64, 0, 0];
                    let write = message(&world, 0x5_0011, words, u8::MAX);
                    let answer = world.server.message(program.number, write).unwrap();
                    // It can have closed the stream, or have ended.
                    if answer.label == 0 {
                        prop_assert_eq!(answer.words, [bytes.len() as u64, 0, 0, 0]);
                    }
                }
                Step::Press(keys) => world.press(keys),
                Step::End(program) => world.end(program),
                Step::Signal(bits) => world.server.signal(bits),
            }
        }

        // A new shell finds everything in order. Nobody else may wait for its line.
        for program in [SHELL, 31, 32, 40] {
            world.end(program);
        }
        prop_assert_eq!(world.control(INIT, 21), Ok(()));
        let shell = world.program(21);
        // `control` has ended whatever code somebody has begun, and it is the first screen.
        prop_assert_eq!(shell.mode(), Ok((USUAL, 0)));
        shell.write(b"\x1b[2J\x1b[Hx");
        world.press([UP]);
        prop_assert!(world.grid.row(0).starts_with('x'));
        shell.set_way(Way::Keys).unwrap();
        shell.all_keys();
        shell.set_way(Way::Lines).unwrap();
        world.press([ctrl('d')]);
        prop_assert_eq!(shell.read_text(BUFFER), "");
    }
}
