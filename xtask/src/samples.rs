//! Finds out from outside which program of a virtual computer uses its processor.
//!
//! locOS does not count this. So QEMU is asked several hundred times per second what the
//! processor does at this moment. If a program is there in 5 of 100 answers, it uses about 5 %
//! of the time. Nothing in locOS is changed for this. Each question only stops its processor for
//! some microseconds.
//!
//! **What is not exact:** if the host has to do something for the virtual computer, that time
//! counts for the program that caused it. And while QEMU imitates a device, it answers no
//! question. So programs that often use devices, such as `log` with the serial port, get too
//! small a share.
//!
//! **How a program is recognised:** the register `cr3` holds the physical address of the top
//! page table. From there, the tables lead to the start of the program's code, which is compared
//! with the files that were put into the image. While the kernel works for a program, `cr3` is
//! still that of the program. So the time of the kernel counts for the one it works for, as it
//! does for turns.

use std::path::Path;
use std::thread;
use std::time::{Duration, Instant};

use crate::Result;
use crate::control::Control;

/// Where the code of every program starts. `user/runtime/linker.ld` says so.
const CODE: u64 = 0x40_0000;

/// The size of a Page and of a page table.
const PAGE: usize = 4096;

/// How many bytes of the code are compared.
const MARK: usize = 128;

/// The bits of an entry in a page table that hold a physical address.
const ADDRESS: u64 = 0x000f_ffff_ffff_f000;

/// The bit of an entry that says that it is in use.
const PRESENT: u64 = 1;

/// The usual time between two questions, in microseconds.
const PAUSE: u64 = 1_000;

/// Who has the processor.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Owner {
    /// The program with this name in the image.
    Program(&'static str),
    /// Nobody. It waits for an interrupt.
    Asleep,
    /// It could not be found out, for example because the program has ended before its code
    /// could be read.
    Unknown,
}

/// What the processor does at one moment.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Sample {
    /// Who has it.
    pub owner: Owner,
    /// Whether the kernel runs.
    pub in_kernel: bool,
}

/// The registers that matter here.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Registers {
    /// The physical address of the top page table, with some other bits.
    cr3: u64,
    /// Whether the kernel runs.
    in_kernel: bool,
    /// Whether the processor waits for an interrupt.
    is_asleep: bool,
}

/// Knows programs by a part of their code.
#[derive(Debug)]
pub struct Marks {
    /// Where this part starts, counted from [`CODE`].
    offset: usize,
    /// The part, for each program.
    marks: Vec<(&'static str, Vec<u8>)>,
}

impl Marks {
    /// Chooses a part in the first Page of the code that differs in all programs. They are given
    /// as names and files.
    ///
    /// # Errors
    /// Fails if a file is no program, or if there is no such part.
    pub fn new(programs: &[(&'static str, Vec<u8>)]) -> Result<Self> {
        let pages = programs
            .iter()
            .map(|(name, file)| match first_page(file) {
                Some(page) => Ok((*name, page)),
                None => Err(format!("{name} is no program with code at {CODE:#x}")),
            })
            .collect::<Result<Vec<_>>>()?;
        for offset in (0..PAGE).step_by(MARK) {
            // A program can be shorter than this.
            let marks: Option<Vec<_>> = pages
                .iter()
                .map(|(name, page)| Some((*name, page.get(offset..offset + MARK)?.to_vec())))
                .collect();
            let Some(marks) = marks else { break };
            let mut parts: Vec<_> = marks.iter().map(|(_, part)| part).collect();
            parts.sort_unstable();
            parts.dedup();
            if parts.len() == programs.len() {
                return Ok(Self { offset, marks });
            }
        }
        Err("two programs start with the same code, so nobody could tell them apart".to_owned())
    }

    /// Finds the program whose top page table is at `cr3`. `read` returns so many numbers of 64
    /// bits from a physical address, or fewer if there is no such memory.
    ///
    /// # Errors
    /// Fails if `read` does.
    fn find(
        &self,
        cr3: u64,
        mut read: impl FnMut(u64, usize) -> Result<Vec<u64>>,
    ) -> Result<Owner> {
        let mut address = cr3 & ADDRESS;
        // Each level uses 9 bits of the address. No program has large pages.
        for shift in [39, 30, 21, 12] {
            let index = CODE >> shift & 0x1ff;
            match read(address + index * 8, 1)?.first() {
                Some(entry) if entry & PRESENT != 0 => address = entry & ADDRESS,
                _ => return Ok(Owner::Unknown),
            }
        }
        let words = read(address + self.offset as u64, MARK / 8)?;
        let part: Vec<u8> = words.iter().flat_map(|word| word.to_le_bytes()).collect();
        let found = self.marks.iter().find(|(_, mark)| *mark == part);
        Ok(found.map_or(Owner::Unknown, |(name, _)| Owner::Program(name)))
    }
}

/// Returns the part of a program's file that is loaded at [`CODE`], up to one Page, or `None` if
/// it is not an ELF file with such a part.
fn first_page(file: &[u8]) -> Option<&[u8]> {
    let word = |at: usize| Some(u64::from_le_bytes(*file.get(at..)?.first_chunk()?));
    let size = |at: usize| usize::try_from(word(at)?).ok();
    if !file.starts_with(b"\x7fELF") {
        return None;
    }
    // The table of segments, whose entries have 56 bytes, and their number.
    let table = size(32)?;
    let count = u16::from_le_bytes(*file.get(56..)?.first_chunk()?);
    (0..usize::from(count)).find_map(|index| {
        let entry = table.checked_add(index * 56)?;
        let kind = u32::from_le_bytes(*file.get(entry..)?.first_chunk()?);
        let [offset, bytes] = [size(entry + 8)?, size(entry + 32)?];
        // Kind 1 is loaded into memory.
        let is_code = kind == 1 && word(entry + 16)? == CODE;
        let end = offset.checked_add(bytes.min(PAGE))?;
        is_code.then(|| file.get(offset..end)).flatten()
    })
}

/// Returns the number behind `name` in the answer to `info registers`, with this base.
fn value(text: &str, name: &str, base: u32) -> Option<u64> {
    let (_, rest) = text.split_once(name)?;
    let end = rest
        .find(|character: char| !character.is_digit(base))
        .unwrap_or(rest.len());
    u64::from_str_radix(&rest[..end], base).ok()
}

/// Reads the answer to `info registers`.
fn registers(text: &str) -> Option<Registers> {
    Some(Registers {
        cr3: value(text, " CR3=", 16)?,
        in_kernel: value(text, " CPL=", 10)? == 0,
        is_asleep: value(text, " HLT=", 10)? == 1,
    })
}

/// Reads the numbers in the answer to `xp`. Only they start with `0x`, and not the addresses.
fn numbers(text: &str) -> Vec<u64> {
    text.split("0x")
        .skip(1)
        .filter_map(|part| u64::from_str_radix(part.get(..16)?, 16).ok())
        .collect()
}

/// Looks at the processor once.
fn look(control: &mut Control, marks: &Marks) -> Result<Sample> {
    let text = control.monitor("info registers")?;
    let Registers {
        cr3,
        in_kernel,
        is_asleep,
    } = registers(&text).ok_or_else(|| format!("cannot read the registers in: {text}"))?;
    let owner = if is_asleep {
        Owner::Asleep
    } else {
        marks.find(cr3, |address, count| {
            let text = control.monitor(&format!("xp /{count}gx {address:#x}"))?;
            Ok(numbers(&text))
        })?
    };
    Ok(Sample { owner, in_kernel })
}

/// Looks at the processor again and again until `end`, through this socket of QEMU.
///
/// # Errors
/// Fails if QEMU does not answer as expected.
pub fn take(socket: &Path, marks: &Marks, end: Instant) -> Result<Vec<Sample>> {
    let mut control = Control::connect(socket)?;
    let mut samples = Vec::new();
    // Equal pauses could keep in step with something that the system does regularly, and then
    // always or never see it. So each is between half and one and a half times as long.
    let mut random: u32 = 1;
    while Instant::now() < end {
        random = random.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        let part = (u64::from(random >> 16) * PAUSE) >> 16;
        thread::sleep(Duration::from_micros(PAUSE / 2 + part));
        samples.push(look(&mut control, marks)?);
    }
    Ok(samples)
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use super::{CODE, MARK, Marks, Owner, PAGE, Registers, first_page, numbers, registers};

    /// Makes a file with one segment for constants, and one for code at `address`.
    fn program(address: u64, code: &[u8]) -> Vec<u8> {
        let mut file = vec![0; 256];
        file[..4].copy_from_slice(b"\x7fELF");
        file[32..40].copy_from_slice(&64_u64.to_le_bytes());
        file[56..58].copy_from_slice(&2_u16.to_le_bytes());
        for (entry, address, size) in [(64, 0x1000, 8), (120, address, code.len())] {
            file[entry] = 1;
            file[entry + 8..entry + 16].copy_from_slice(&256_u64.to_le_bytes());
            file[entry + 16..entry + 24].copy_from_slice(&address.to_le_bytes());
            file[entry + 32..entry + 40].copy_from_slice(&(size as u64).to_le_bytes());
        }
        file.extend(code);
        file
    }

    #[test]
    fn the_first_page_of_the_code_is_found() {
        let code: Vec<u8> = (0..=255).cycle().take(5_000).collect();
        assert_eq!(first_page(&program(CODE, &code)), Some(&code[..PAGE]));
        assert_eq!(first_page(&program(CODE, &code[..9])), Some(&code[..9]));
        assert_eq!(first_page(&program(CODE + 4096, &code)), None);
        assert_eq!(first_page(b"\x7fELF"), None);
        assert_eq!(first_page(b""), None);
        // It says that it is longer than it is.
        let file = program(CODE, &code);
        assert_eq!(first_page(&file[..file.len() - 4_990]), None);
    }

    /// The code of three programs. The first two begin in the same way.
    fn programs() -> [(&'static str, Vec<u8>); 3] {
        let code = |start: u8, rest: u8| [[start; MARK], [rest; MARK]].concat();
        [("a", code(1, 2)), ("b", code(1, 3)), ("c", code(4, 3))]
    }

    /// Makes [`Marks`] for programs with this code.
    fn marks(programs: &[(&'static str, Vec<u8>)]) -> crate::Result<Marks> {
        let files: Vec<_> = programs
            .iter()
            .map(|(name, code)| (*name, program(CODE, code)))
            .collect();
        Marks::new(&files)
    }

    #[test]
    fn a_part_is_chosen_only_if_it_tells_all_programs_apart() {
        // `b` and `c` have the same second part.
        assert!(marks(&programs()).is_err());
        let [a, b, c] = programs();
        assert_eq!(marks(&[a.clone(), b.clone()]).unwrap().offset, MARK);
        assert_eq!(marks(&[a, c]).unwrap().offset, 0);
        assert!(marks(&[b.clone(), b]).is_err());
    }

    #[test]
    fn a_program_is_found_through_its_page_tables() {
        let [a, b, _] = programs();
        let marks = marks(&[a, b.clone()]).unwrap();
        // The address 0x40_0000 has the indexes 0, 0, 2 and 0.
        let mut memory: HashMap<u64, u64> = [
            (0x1000, 0x2067),
            (0x2000, 0x3067),
            (0x3010, 0x4067),
            // Bits above the address must not matter.
            (0x4000, 1 << 63 | 0x5025),
        ]
        .into();
        for (place, word) in (0x5000..).step_by(8).zip(b.1.chunks(8)) {
            memory.insert(place, u64::from_le_bytes(word.try_into().unwrap()));
        }
        let find = |memory: &HashMap<u64, u64>, cr3| {
            let read = |address: u64, count| {
                let places = (address..).step_by(8).take(count);
                Ok(places
                    .map_while(|place| memory.get(&place).copied())
                    .collect())
            };
            marks.find(cr3, read)
        };
        assert_eq!(find(&memory, 0x1000), Ok(Owner::Program("b")));
        assert_eq!(find(&memory, 0x1018), Ok(Owner::Program("b")));
        assert_eq!(find(&memory, 0x9000), Ok(Owner::Unknown));
        // Other code, an entry that is not in use, and a table that is gone.
        for (place, word) in [
            (0x5000 + MARK as u64, 0),
            (0x3010, 0x4066),
            (0x2000, 0x8067),
        ] {
            let mut changed = memory.clone();
            changed.insert(place, word);
            assert_eq!(find(&changed, 0x1000), Ok(Owner::Unknown), "{place:#x}");
        }
    }

    /// An answer as QEMU 11.2 prints it: `target/i386/cpu-dump.c` has the format. The ends of
    /// lines are those of JSON.
    const ANSWER: &str = r#"{"return": "\r\nCPU#0\r\nRAX=0000000000000000 RBX=0000000000000001 RCX=0000000000000002 RDX=0000000000000003\r\nRIP=0000000000401234 RFL=00000246 [---Z-P-] CPL=3 II=0 A20=1 SMM=0 HLT=0\r\nES =0000 0000000000000000 00000000 00000000\r\nCR0=80050033 CR2=0000000000000000 CR3=000000001fe3a000 CR4=00350ef0\r\n"}"#;

    #[test]
    fn the_registers_are_read() {
        let program = Registers {
            cr3: 0x1fe3_a000,
            in_kernel: false,
            is_asleep: false,
        };
        assert_eq!(registers(ANSWER), Some(program));
        let asleep = ANSWER.replace("CPL=3", "CPL=0").replace("HLT=0", "HLT=1");
        let expected = Registers {
            in_kernel: true,
            is_asleep: true,
            ..program
        };
        assert_eq!(registers(&asleep), Some(expected));
        assert_eq!(registers(r#"{"return": "No CPU available\r\n"}"#), None);
    }

    #[test]
    fn the_numbers_in_memory_are_read() {
        let answer = r#"{"return": "00005000: 0x0123456789abcdef 0x0000000000000002\r\n00005010: 0x0000000000000003\r\n"}"#;
        assert_eq!(numbers(answer), [0x0123_4567_89ab_cdef, 2, 3]);
        let answer = r#"{"return": "00005000: Cannot access memory\r\n"}"#;
        assert_eq!(numbers(answer), []);
    }
}
