//! A processor on paper, and the page as a program.

use std::cell::RefCell;
use std::collections::BTreeSet;
use std::rc::Rc;

use random::{Instruction, Processor, RandomServer};
use sha2::{Digest, Sha256};

/// "It takes 64 numbers with 64 bits each."
pub const COUNT: usize = 64;
/// "Then `random` tries again, up to 1,000 times for each number."
pub const TRIES: usize = 1_000;

/// What one generator delivers, one entry for each time that somebody asks. After the last one,
/// it goes on with numbers that differ from each other.
pub type Script = Vec<Option<u64>>;

/// A generator.
#[derive(Clone, Debug, Default)]
pub struct Generator {
    pub exists: bool,
    pub script: Script,
    /// Says "none at the moment" for ever after the script.
    pub is_dry: bool,
    /// How often somebody has asked it.
    pub asked: usize,
}

impl Generator {
    /// A processor without this instruction.
    pub fn missing() -> Self {
        Self::default()
    }

    /// It delivers this, and then good numbers.
    pub fn new(script: Script) -> Self {
        Self {
            exists: true,
            script,
            ..Self::default()
        }
    }

    /// The answer number `at`. `salt` keeps the two generators apart.
    fn answer(&self, at: usize, salt: u64) -> Option<u64> {
        let later = (!self.is_dry).then(|| good(salt + at as u64));
        self.script.get(at).copied().unwrap_or(later)
    }
}

/// A number that looks like noise. Another `seed` gives another number.
pub fn good(seed: u64) -> u64 {
    // SplitMix64, which is a permutation.
    let mut z = seed.wrapping_add(0x9e37_79b9_7f4a_7c15);
    z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    z ^ (z >> 31)
}

/// So many good numbers.
pub fn numbers(count: usize, seed: u64) -> Script {
    (0..count as u64).map(|at| Some(good(seed + at))).collect()
}

/// The processor. A copy is the same one.
#[derive(Clone, Debug, Default)]
pub struct Paper(pub Rc<RefCell<Parts>>);

#[derive(Clone, Debug, Default)]
pub struct Parts {
    pub seed: Generator,
    pub rand: Generator,
    /// What the counter shows, and by how much it grows each time that somebody reads it.
    pub counter: u64,
    pub step: u64,
}

impl Paper {
    pub fn new(seed: Generator, rand: Generator) -> Self {
        Self(Rc::new(RefCell::new(Parts {
            seed,
            rand,
            counter: 0x0123_4567_89ab_cdef,
            step: 0x1_0001,
        })))
    }

    /// The same processor at the same moment, as another one.
    pub fn twin(&self) -> Self {
        Self(Rc::new(RefCell::new(self.0.borrow().clone())))
    }

    pub fn start(&self) -> Option<RandomServer<Self>> {
        RandomServer::start(self.clone()).ok()
    }

    /// How often each of the two was asked.
    pub fn asked(&self) -> (usize, usize) {
        let parts = self.0.borrow();
        (parts.seed.asked, parts.rand.asked)
    }
}

impl Processor for Paper {
    fn has(&mut self, instruction: Instruction) -> bool {
        let parts = self.0.borrow();
        match instruction {
            Instruction::RdSeed => parts.seed.exists,
            Instruction::RdRand => parts.rand.exists,
        }
    }

    fn number(&mut self, instruction: Instruction) -> Option<u64> {
        let mut parts = self.0.borrow_mut();
        let (generator, salt) = match instruction {
            Instruction::RdSeed => (&mut parts.seed, 1 << 40),
            Instruction::RdRand => (&mut parts.rand, 1 << 50),
        };
        // On a real processor, this would be an invalid instruction.
        assert!(generator.exists, "{instruction} does not exist");
        generator.asked += 1;
        generator.answer(generator.asked - 1, salt)
    }

    fn counter(&mut self) -> u64 {
        let mut parts = self.0.borrow_mut();
        parts.counter = parts.counter.wrapping_add(parts.step);
        parts.counter
    }
}

/// The page as a program. It uses a processor of its own.
pub struct Page {
    processor: Paper,
    source: Instruction,
    state: [u8; 32],
    /// The number before.
    last: u64,
}

fn hash(parts: &[&[u8]]) -> [u8; 32] {
    let mut hash = Sha256::new();
    for part in parts {
        hash.update(part);
    }
    hash.finalize().into()
}

impl Page {
    /// "It tries `RDSEED` first, and `RDRAND` if there is no `RDSEED` or if that is not good."
    pub fn start(processor: Paper) -> Option<Self> {
        let mut processor = processor;
        for source in [Instruction::RdSeed, Instruction::RdRand] {
            if !processor.has(source) {
                continue;
            }
            if let Some(numbers) = Self::check(&mut processor, source) {
                let mut bytes: Vec<u8> = numbers.iter().flat_map(|n| n.to_le_bytes()).collect();
                bytes.extend(processor.counter().to_le_bytes());
                return Some(Self {
                    processor,
                    source,
                    state: hash(&[&bytes]),
                    last: numbers[COUNT - 1],
                });
            }
        }
        None
    }

    /// "The source is good if it has delivered all 64, no two are equal, and none is 0 or has all
    /// bits set."
    fn check(processor: &mut Paper, source: Instruction) -> Option<Vec<u64>> {
        let mut numbers = Vec::new();
        for _ in 0..COUNT {
            numbers.push((0..TRIES).find_map(|_| processor.number(source))?);
        }
        let different: BTreeSet<_> = numbers.iter().collect();
        let is_good =
            different.len() == COUNT && !numbers.iter().any(|n| [0, u64::MAX].contains(n));
        is_good.then_some(numbers)
    }

    /// The four words of the next answer.
    pub fn draw(&mut self) -> [u64; 4] {
        // "The answer is the SHA-256 of the byte 1 and the state."
        let answer = hash(&[&[1], &self.state]);
        // "Each of the four numbers is asked for once. If the processor has none at the moment, or
        // one that is 0, has all bits set or equals the one before, 0 goes in instead."
        let mut four = Vec::new();
        for _ in 0..4 {
            let number = self.processor.number(self.source).unwrap_or(0);
            let is_good = number != 0 && number != u64::MAX && number != self.last;
            if number != 0 {
                self.last = number;
            }
            four.extend(if is_good { number } else { 0 }.to_le_bytes());
        }
        // "The new state is the SHA-256 of the byte 2, the old state, four new numbers of the
        // processor and its counter."
        let counter = self.processor.counter().to_le_bytes();
        self.state = hash(&[&[2], &self.state, &four, &counter]);
        // "8 random bytes" in each word, and "all numbers go in with the lowest byte first".
        let (words, _) = answer.as_chunks::<8>();
        [0, 1, 2, 3].map(|at| u64::from_le_bytes(words[at]))
    }
}
