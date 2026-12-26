//! Tests of the server for random numbers with processors on paper, against
//! `docs/spec/random.md`.
#![expect(
    clippy::unwrap_used,
    clippy::panic,
    reason = "a test fails by panicking"
)]

use std::collections::BTreeSet;
use std::fmt::Write as _;
use std::process::{Command, Stdio};

use protocol::common::BUFFER;
use protocol::random::{Answer, DRAW, NUMBER, Request, VERSION};
use protocol::{Argument, Error, Failure, Message};
use random::Instruction::{RdRand, RdSeed};
use random::{Instruction, NUMBERS, Problem, Processor, RandomServer, TRIES};
use runtime::stand_in::StandIn;

/// What an instruction delivers at its first call, its second one, and so on.
type Script = Box<dyn FnMut(usize) -> Option<u64>>;

/// A processor on paper.
struct Paper {
    /// What `RDSEED` and `RDRAND` do. `None` if there is no such instruction.
    instructions: [Option<Script>; 2],
    /// How often each was called.
    calls: [usize; 2],
    /// What the counter says. It goes on by 1 whenever somebody looks.
    counter: u64,
}

fn place(instruction: Instruction) -> usize {
    match instruction {
        RdSeed => 0,
        RdRand => 1,
    }
}

impl Paper {
    fn new(seed: Option<Script>, rand: Option<Script>) -> Self {
        Self {
            instructions: [seed, rand],
            calls: [0; 2],
            counter: 1_000,
        }
    }
}

impl Processor for &mut Paper {
    fn has(&mut self, instruction: Instruction) -> bool {
        self.instructions[place(instruction)].is_some()
    }

    fn number(&mut self, instruction: Instruction) -> Option<u64> {
        let place = place(instruction);
        let call = self.calls[place];
        self.calls[place] += 1;
        // The server may not use an instruction that does not exist.
        self.instructions[place].as_mut().unwrap()(call)
    }

    fn counter(&mut self) -> u64 {
        self.counter += 1;
        self.counter - 1
    }
}

/// Number `index` of a generator that works.
fn good(index: usize) -> u64 {
    0x9e37_79b9_7f4a_7c15_u64.wrapping_mul(index as u64 + 1)
}

#[expect(clippy::unnecessary_wraps, reason = "every script is like that")]
fn works() -> Option<Script> {
    Some(Box::new(|call| Some(good(call))))
}

/// Works, but for the calls that `other` knows.
#[expect(clippy::unnecessary_wraps, reason = "every script is like that")]
fn except(other: impl Fn(usize) -> Option<Option<u64>> + 'static) -> Option<Script> {
    Some(Box::new(move |call| {
        other(call).unwrap_or(Some(good(call)))
    }))
}

/// The first answers of a server. The processor must have a good source.
fn answers(paper: &mut Paper, count: usize) -> Vec<[u64; 4]> {
    let Ok(mut server) = RandomServer::start(paper) else {
        panic!("no good source");
    };
    (0..count).map(|_| server.draw()).collect()
}

/// What is wrong with the two instructions.
fn problems(paper: &mut Paper) -> [(Instruction, Problem); 2] {
    match RandomServer::start(paper) {
        Ok(server) => panic!("{} is good", server.instruction()),
        Err(problems) => problems,
    }
}

/// The answers were computed with `sha256sum` from the inputs that the page describes. The next
/// test does the same for more of them, if the program is there.
#[test]
fn the_answers_are_those_of_another_program() {
    let first = [
        0xaca0_2cae_094e_efa1,
        0x0c4e_f62c_056a_0d40,
        0x7423_400d_1740_87a7,
        0x2217_8b6d_36ec_6cda,
    ];
    let expected = [
        first,
        [
            0x5da7_1b09_a625_0780,
            0xc703_d94e_f743_aee6,
            0xde0c_4043_e71d_7a9c,
            0x54ee_0c61_4af8_9171,
        ],
        [
            0x1d4f_479e_3f18_fe86,
            0x685c_63fd_66ad_aa74,
            0x16da_677a_0d36_1439,
            0x6279_3726_e401_fa0f,
        ],
    ];
    assert_eq!(answers(&mut Paper::new(works(), None), 3), expected);

    // From the first request on, the processor delivers nothing.
    let stops = except(|call| (call >= NUMBERS).then_some(None));
    let expected = [
        first,
        [
            0xc633_e46a_6076_7b28,
            0x024a_9742_fd40_6a3e,
            0xf243_ac82_5704_8ec4,
            0x177d_a1ee_212a_83d9,
        ],
        [
            0xbe13_fc8c_a361_3615,
            0x922c_355c_511b_cf8a,
            0x6983_a435_6724_8f93,
            0xcb12_05a0_eb54_f8e2,
        ],
    ];
    assert_eq!(answers(&mut Paper::new(stops, None), 3), expected);

    // Some numbers are missing or no good: none, 0, all bits, the same again, and one that
    // repeats a good one.
    let some = except(|call| {
        let number = match call.checked_sub(NUMBERS)? {
            0 => Some(good(64)),
            1 => None,
            2 => Some(0),
            3 | 4 => Some(u64::MAX),
            5 | 6 => Some(good(65)),
            7 => Some(good(66)),
            _ => return None,
        };
        Some(number)
    });
    let expected = [
        first,
        [
            0x3323_47dc_d4e0_3ff7,
            0xefdd_a42a_b6c5_a4fc,
            0x05c8_9c73_ec19_5566,
            0x234a_1867_adaa_1af0,
        ],
        [
            0xb631_9274_553b_928f,
            0x2bdb_f837_84d5_c6d2,
            0x1c84_8ce2_2620_ffad,
            0x014e_b600_1f30_8f3a,
        ],
    ];
    assert_eq!(answers(&mut Paper::new(some, None), 3), expected);
}

/// Computes SHA-256 with `sha256sum`. `None` if this system does not have it.
fn sha256sum(bytes: &[u8]) -> Option<[u8; 32]> {
    use std::io::Write as _;

    let mut command = Command::new("sha256sum");
    command.stdin(Stdio::piped()).stdout(Stdio::piped());
    let mut child = command.spawn().ok()?;
    child.stdin.take()?.write_all(bytes).ok()?;
    let output = child.wait_with_output().ok()?;
    let text = String::from_utf8(output.stdout).ok()?;
    let mut hash = [0; 32];
    for (index, byte) in hash.iter_mut().enumerate() {
        *byte = u8::from_str_radix(text.get(2 * index..2 * index + 2)?, 16).ok()?;
    }
    Some(hash)
}

/// "All inputs have a fixed length, and all numbers go in with the lowest byte first."
#[test]
fn a_long_chain_is_that_of_another_program() {
    let mut paper = Paper::new(works(), None);
    let answers = answers(&mut paper, 50);
    let bytes = |numbers: std::ops::Range<usize>| numbers.flat_map(|n| good(n).to_le_bytes());
    let mut input: Vec<u8> = bytes(0..NUMBERS).collect();
    input.extend(1_000_u64.to_le_bytes());
    let Some(mut state) = sha256sum(&input) else {
        // The numbers in the test above came from the same program.
        return;
    };
    for (index, answer) in answers.iter().enumerate() {
        let expected = sha256sum(&[&[1][..], &state].concat()).unwrap_or_default();
        assert_eq!(answer.map(u64::to_le_bytes).as_flattened(), expected);
        let mut input = vec![2];
        input.extend(state);
        let first = NUMBERS + 4 * index;
        input.extend(bytes(first..first + 4));
        input.extend((1_001 + index as u64).to_le_bytes());
        state = sha256sum(&input).unwrap_or_default();
    }
}

/// "It tries `RDSEED` first, and `RDRAND` if there is no `RDSEED` or if that is not good."
#[test]
fn the_first_good_instruction_counts() {
    let start = |seed, rand| {
        let mut paper = Paper::new(seed, rand);
        let instruction = RandomServer::start(&mut paper).map(|server| server.instruction());
        (instruction, paper.calls)
    };
    assert_eq!(start(works(), works()), (Ok(RdSeed), [NUMBERS, 0]));
    assert_eq!(start(works(), None), (Ok(RdSeed), [NUMBERS, 0]));
    assert_eq!(start(None, works()), (Ok(RdRand), [0, NUMBERS]));
    let broken = except(|call| (call == 63).then_some(Some(0)));
    assert_eq!(start(broken, works()), (Ok(RdRand), [NUMBERS, NUMBERS]));

    // Nothing from the broken one goes in, and later numbers come from the good one too.
    let broken = except(|call| (call == 63).then_some(Some(0)));
    let mut paper = Paper::new(broken, works());
    let expected = answers(&mut Paper::new(None, works()), 5);
    assert_eq!(answers(&mut paper, 5), expected);
    assert_eq!(paper.calls, [NUMBERS, NUMBERS + 20]);
}

/// "Good if it has delivered all 64, no two are equal, and none is 0 or has all bits set."
#[test]
fn one_bad_number_is_enough() {
    let missing = (RdRand, Problem::Missing);
    for call in [0, 1, 31, 63] {
        for wrong in [0, u64::MAX] {
            let script = except(move |now| (now == call).then_some(Some(wrong)));
            let found = problems(&mut Paper::new(script, None));
            assert_eq!(found, [(RdSeed, Problem::Wrong(wrong)), missing]);
        }
    }
    for (first, second) in [(0, 1), (0, 63), (62, 63), (30, 40)] {
        let script = except(move |now| (now == second).then_some(Some(good(first))));
        let found = problems(&mut Paper::new(script, None));
        assert_eq!(found, [(RdSeed, Problem::Repeats(good(first))), missing]);
    }
    // The same number again and again, as some processors deliver it after sleeping.
    let stuck = |number| except(move |_| Some(Some(number)));
    let found = problems(&mut Paper::new(stuck(5), stuck(u64::MAX)));
    let expected = [
        (RdSeed, Problem::Repeats(5)),
        (RdRand, Problem::Wrong(u64::MAX)),
    ];
    assert_eq!(found, expected);
    // A number beyond the 64 does not count any more.
    let script = except(|now| (now == 64).then_some(Some(0)));
    assert_eq!(answers(&mut Paper::new(script, None), 2).len(), 2);
}

/// "Then `random` tries again, up to 1,000 times for each number."
#[test]
fn a_number_may_take_a_thousand_tries() {
    // Every number comes with the last try that counts.
    let slow = |tries: usize| {
        let script = move |call: usize| (call % tries == tries - 1).then(|| good(call / tries));
        Some(Box::new(script) as Script)
    };
    let mut paper = Paper::new(slow(TRIES), None);
    assert!(RandomServer::start(&mut paper).is_ok());
    assert_eq!(paper.calls, [NUMBERS * 1_000, 0]);
    let mut paper = Paper::new(slow(TRIES + 1), None);
    let silent = (RdSeed, Problem::Silent);
    assert_eq!(problems(&mut paper), [silent, (RdRand, Problem::Missing)]);
    assert_eq!(paper.calls, [1_000, 0]);

    // It can also stop in the middle.
    let stops = except(|call| (call >= 40).then_some(None));
    let mut paper = Paper::new(None, stops);
    let expected = [(RdSeed, Problem::Missing), (RdRand, Problem::Silent)];
    assert_eq!(problems(&mut paper), expected);
    assert_eq!(paper.calls, [0, 1_040]);
}

/// "The counter alone goes in. The state is still secret then, so the answers stay good."
#[test]
fn a_generator_that_stops_later_harms_nobody() {
    for later in [None, Some(0), Some(u64::MAX), Some(7)] {
        let script = || except(move |call| (call >= NUMBERS + 10).then_some(later));
        let mut paper = Paper::new(script(), None);
        let all = answers(&mut paper, 1_000);
        let words: BTreeSet<u64> = all.iter().flatten().copied().collect();
        assert_eq!(words.len(), 4_000, "{later:?}");
        // Each request asks four times and does not wait.
        assert_eq!(paper.calls, [NUMBERS + 4_000, 0]);

        // The counter makes a difference.
        let mut other = Paper::new(script(), None);
        other.counter += 1;
        assert_ne!(answers(&mut other, 1)[0], all[0]);
    }
}

/// So the log tells which computer cannot be used, and why.
#[test]
fn reasons_can_be_read() {
    let mut text = String::new();
    for problem in [
        Problem::Missing,
        Problem::Silent,
        Problem::Wrong(u64::MAX),
        Problem::Repeats(5),
    ] {
        writeln!(text, "{RdSeed}: {problem}").unwrap_or_default();
    }
    let expected = "\
RDSEED: this processor does not have it
RDSEED: it delivers nothing in 1000 tries
RDSEED: it delivers 0xffffffffffffffff
RDSEED: it delivers 0x5 twice
";
    assert_eq!(text, expected);
    assert_eq!(RdRand.to_string(), "RDRAND");
}

#[test]
fn clients_get_what_the_page_says() {
    let mut paper = Paper::new(works(), None);
    let expected = answers(&mut Paper::new(works(), None), 2);
    let Ok(server) = RandomServer::start(&mut paper) else {
        panic!("no good source");
    };
    let server = StandIn::<_, 8>::new(server);
    let (one, other) = (server.client(14), server.client(40));
    let version = Answer::Describe { version: VERSION };
    assert_eq!(one.ask(Request::Describe), Ok(version));
    let draw = |words| Ok::<_, Failure>(Answer::Draw { words });
    assert_eq!(one.ask(Request::Draw), draw(expected[0]));
    assert_eq!(other.ask(Request::Draw), draw(expected[1]));

    // "There is no `buffer`", and a word that is not 0 is refused.
    let send = |operation, words| server.message(14, Message::request(NUMBER, operation, words));
    let unknown = Error::UnknownOperation.encode();
    assert_eq!(send(BUFFER, [0; 4]), Some(unknown));
    assert_eq!(send(DRAW + 1, [0; 4]), Some(unknown));
    let unused = Error::InvalidArgument(Argument::Unused).encode();
    for word in 0..4 {
        let mut words = [0; 4];
        words[word] = 1;
        assert_eq!(send(DRAW, words), Some(unused));
    }
}
