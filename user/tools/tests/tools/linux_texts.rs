//! The tools that read texts and search files, and those of this computer, with the same lines
//! and the same files. These tests do nothing without the GNU tools.

use std::fs;

use proptest::prelude::*;
use proptest::sample::{select, subsequence};

use crate::linux::{Folder, has_gnu_tools};
use crate::world::{Line, World};

/// What the output of both tools must have in common.
#[derive(Clone, Copy)]
enum Same {
    /// Everything.
    Bytes,
    /// The same words in each row, because columns can have another width.
    Words,
    /// The same rows, because on Linux, folders have no order.
    Rows,
}

/// The same files for both.
struct Pair {
    theirs: Folder,
    ours: World,
}

impl Pair {
    /// Makes files with these contents. A path with `/` at its end is a folder.
    fn new(files: &[(&str, &[u8])]) -> Self {
        let (theirs, ours) = (Folder::empty(), World::new());
        for (path, contents) in files {
            let whole = theirs.0.join(path);
            if path.ends_with('/') {
                fs::create_dir_all(whole).unwrap();
                ours.add(path);
                continue;
            }
            fs::create_dir_all(whole.parent().unwrap()).unwrap();
            fs::write(whole, contents).unwrap();
            if let Some((folder, _)) = path.rsplit_once('/') {
                ours.add(&format!("{folder}/"));
            }
            ours.write(path, contents);
        }
        Self { theirs, ours }
    }

    /// Runs a line with both. For `grep`, theirs gets `-a`, because it only says that there is
    /// something in a file that is no text. Ours prints the line.
    #[track_caller]
    fn compare(&self, line: &Line<'_>, same: Same) {
        let mut theirs = Line {
            words: line.words.clone(),
            ..*line
        };
        if theirs.words[0] == "grep" {
            theirs.words.insert(1, "-a");
        }
        let (result, out, has_message) = self.theirs.run_line(&theirs);
        let (our_result, our_out, errors) = self.ours.run_line(line);
        let words = &line.words;
        assert_eq!(our_result, result, "{words:?}: {errors}");
        assert_eq!(!errors.is_empty(), has_message, "{words:?}: {errors}");
        let show = |out: &[u8]| -> Vec<Vec<u8>> {
            let rows = out.split_inclusive(|byte| *byte == b'\n');
            let mut rows: Vec<Vec<u8>> = match same {
                Same::Bytes | Same::Rows => rows.map(<[u8]>::to_vec).collect(),
                Same::Words => {
                    let words = |row: &[u8]| {
                        let words = row.split(u8::is_ascii_whitespace);
                        let words: Vec<_> = words.filter(|word| !word.is_empty()).collect();
                        words.join(&b' ')
                    };
                    rows.map(words).collect()
                }
            };
            if matches!(same, Same::Rows) {
                rows.sort();
            }
            rows
        };
        // Newer versions put a name with a space in quotes.
        let out = replace(&out, b"'standard input'", b"standard input");
        if show(&our_out) != show(&out) {
            let [ours, theirs] = [our_out, out].map(|out| out.escape_ascii().to_string());
            panic!("{words:?}\nours:   {ours}\ntheirs: {theirs}");
        }
    }

    #[track_caller]
    fn compare_all(&self, lines: &[&str], same: Same) {
        for line in lines {
            self.compare(&Line::read(line), same);
        }
    }
}

fn replace(bytes: &[u8], old: &[u8], new: &[u8]) -> Vec<u8> {
    let mut rest = bytes;
    let mut out = Vec::new();
    while let Some((first, others)) = rest.split_first() {
        if let Some(behind) = rest.strip_prefix(old) {
            out.extend(new);
            rest = behind;
        } else {
            out.push(*first);
            rest = others;
        }
    }
    out
}

/// A few files with everything that is special about lines.
fn texts() -> Pair {
    let many: String = (1..=30).map(|line| format!("line {line}\n")).collect();
    let long = [
        &b"x".repeat(70_000)[..],
        b"needle",
        &b"y".repeat(140_000),
        b"\nshort needle\n",
        &b"z".repeat(65_535),
        b"\n",
        &b"w".repeat(200_000),
    ]
    .concat();
    // The text lies across the end of the first piece.
    let across = [&b"\n".repeat(65_533)[..], b"needle\nend"].concat();
    // Without 0xa0, which separates words on Linux, but not in the specification.
    let bytes: Vec<u8> = (0..=0x9f).chain(0xa1..=0xff).cycle().take(3_000).collect();
    Pair::new(&[
        ("a", b"one\ntwo\nThree one\n"),
        ("open", b"two\none"),
        ("empty", b""),
        ("blank", b"\n\n\n"),
        ("many", many.as_bytes()),
        ("long", &long),
        ("across", &across),
        ("bytes", &bytes),
        ("zeros", b"one\0two\none\0\n\0\n"),
        ("spaces", b"  one\t two\x0bthree\x0cfour\rfive \n \n"),
        ("marks", b"a.b\na*b\n[x]\n^$\\\naxb\n"),
        ("d/f", b"one\n"),
        ("d/.h", b"one\nOne"),
        ("d/e/g", b"none\n"),
        ("d/e/z/", b""),
        ("-x", b"-x one\n"),
        (
            "numbers",
            b"10\n9\n-3\n 5\n\t5\n0\n-0\n\nx\n+7\n1.5\n1.50\n1.49\n-1.5\n.5\n-.5\n007\n7\n7a\n\
              - 4\n--4\n1e3\n1,000\n12345678901234567890123\n12345678901234567890122\n0.0\n-0.00\n\
              .\n-\n1.\n1..5\n\xff\n",
        ),
    ])
}

#[test]
fn grep_does_what_it_does_on_linux() {
    if !has_gnu_tools() {
        return;
    }
    let pair = texts();
    pair.compare_all(
        &[
            "grep",
            "grep -F",
            "grep -n",
            "grep one a",
            "grep one a open",
            "grep one a a",
            "grep one empty",
            "grep none a",
            "grep '' a",
            "grep '' open empty blank",
            "grep -c '' open empty blank zeros",
            "grep -v '' a",
            "grep -vn one a open",
            "grep -n one a",
            "grep -n one a open",
            "grep -c one a",
            "grep -c one a open empty",
            "grep -cv one a open empty",
            "grep -cn one a",
            "grep -i ONE a d/.h",
            "grep -i thREE a",
            "grep three a",
            "grep -F one a",
            "grep -F . marks",
            "grep -F a*b marks",
            "grep -F [x] marks",
            "grep -F ^$\\ marks",
            "grep needle long",
            "grep -n needle long across",
            "grep -v needle long across",
            "grep -c x long",
            "grep -c y long across",
            "grep -vc needle long across",
            "grep one zeros",
            "grep one bytes a",
            "grep -i abc bytes",
            "grep one < a",
            "grep one - a < open",
            "grep -n one - < open",
            "grep -c one - - < open",
            "grep one none",
            "grep one a none",
            "grep one none a",
            "grep zzz a none",
            "grep one ''",
            "grep one a/",
            "grep one d",
            "grep one d a",
            "grep -c one d",
            "grep -c one a d none",
            "grep -- -x -x",
            "grep one -- -x a",
            "grep one a -n",
            "grep -niv ONE a",
            "grep -nk one a",
            "grep -n",
            "grep -r one a",
            "grep -r one a none",
            "grep -r one - < a",
            "grep -r one none",
            "grep -r one ''",
            "grep one a > new",
            "grep one a >> a",
            "grep one open a >> a",
            "grep one < a >> a",
            "grep -c one a >> new",
            "grep one a > a",
        ],
        Same::Bytes,
    );
    let pair = texts();
    pair.compare_all(
        &[
            "grep -r one",
            "grep -rn one .",
            "grep -rc one ./d",
            "grep -rc one",
            "grep -ri one d a",
            "grep -r one d/",
            "grep -r one d/e",
            "grep -r one d/e/..",
            "grep -rv one d open",
            "grep -r one d none",
            "grep -r one d/e/z",
            "grep -r zzz d",
            "grep -r one < a",
            "grep -r one a/",
            "grep -r one d >> d/f",
            "grep -rc one d >> d/f",
        ],
        Same::Rows,
    );
}

#[test]
fn wc_does_what_it_does_on_linux() {
    if !has_gnu_tools() {
        return;
    }
    let pair = texts();
    pair.compare_all(
        &[
            "wc a",
            "wc a open empty blank many long across bytes zeros spaces numbers",
            "wc -l a open",
            "wc -w a spaces",
            "wc -c a",
            "wc -cl a",
            "wc -wl -c a",
            "wc -ww a",
            "wc < a",
            "wc -l < a",
            "wc - < a",
            "wc a - open < spaces",
            "wc - - < a",
            "wc none",
            "wc none a",
            "wc a none",
            "wc d",
            "wc d a",
            "wc -w d",
            "wc a/",
            "wc ''",
            "wc -- -x",
            "wc a -l",
            "wc -9 a",
            "wc a > new",
            "wc a >> a",
        ],
        Same::Words,
    );
}

#[test]
fn head_and_tail_do_what_they_do_on_linux() {
    if !has_gnu_tools() {
        return;
    }
    let pair = texts();
    for line in [
        "head many",
        "head -n 3 many",
        "head -n3 many",
        "head -n 0 many",
        "head -n 007 many",
        "head -n 30 many",
        "head -n 31 many",
        "head -n 99999999999999999999999 many",
        "head -n 1 -n 2 many",
        "head many -n 2",
        "head -n 2 a many open empty blank",
        "head -n 0 a many",
        "head a many open empty a",
        "head -n 1 long",
        "head -n 2 long",
        "head -n 65534 across",
        "head -n 65533 across",
        "head zeros bytes",
        "head < many",
        "head -n 2 - < many",
        "head -n 2 a - < many",
        "head none",
        "head none a",
        "head a none a",
        "head d",
        "head d a",
        "head a d a",
        "head ''",
        "head a/",
        "head -- -x",
        "head -n",
        "head -n '' a",
        "head -n x a",
        "head -n 1x a",
        "head -n 1 -n x a",
        "head -9x a",
        "head -y a",
        "head -n 2 many > new",
    ] {
        pair.compare_all(&[line], Same::Bytes);
        // `tail -n 0` does not even look at the files on Linux. Ours does as `head -n 0`.
        if !line.contains("-n 0 ") {
            pair.compare_all(&[&line.replacen("head", "tail", 1)], Same::Bytes);
        }
    }
    // `tail` reads everything, so nothing is left for the second time.
    pair.compare_all(
        &[
            "head -n 2 - - - < many",
            "head -n 2 - a - < many",
            "tail -n 2 - - < many",
            "tail a >> a",
        ],
        Same::Bytes,
    );
}

#[test]
fn sort_does_what_it_does_on_linux() {
    if !has_gnu_tools() {
        return;
    }
    let paths = [
        "a",
        "open a",
        "empty",
        "blank a open",
        "many",
        "long many",
        "bytes",
        "zeros spaces",
        "numbers",
        "numbers many numbers",
        "a a",
        "",
        "-",
        "- a",
        "- -",
        "-- -x",
        "none",
        "d",
        "''",
    ];
    for options in ["", "-r", "-n", "-u", "-rn", "-nu", "-ur", "-n -u -r"] {
        // The computer on paper cannot start 100 programs.
        let pair = texts();
        for paths in paths {
            let line = format!("sort {options} {paths} < numbers");
            pair.compare_all(&[&line], Same::Bytes);
        }
    }
    texts().compare_all(
        &[
            "sort -9 a",
            "sort a -r",
            "sort a > new",
            "sort a >> a",
            "sort -r a",
        ],
        Same::Bytes,
    );
}

#[test]
fn find_does_what_it_does_on_linux() {
    if !has_gnu_tools() {
        return;
    }
    let paths = [
        "", ".", "./", "d", "d/", "d//", "d/.", "d/e/..", "d/e d", "a", "a d", "a/", "none",
        "none d", "d none", "''", "d d", "-",
    ];
    let options = [
        "",
        "-type f",
        "-type d",
        "-type f -type d",
        "-name a",
        "-name *",
        "-name .*",
        "-name ?",
        "-name d",
        "-name .",
        "-name ''",
        "-name *e*",
        "-name ?*?",
        "-name d/f",
        "-name * -type f",
        "-type d -name *",
        "-name ?????* -name *s",
        "-name -x",
        "-name",
        "-type",
        "-type x",
        "-type ''",
        "-size",
        "--name a",
    ];
    for paths in paths {
        let pair = texts();
        for options in options {
            pair.compare_all(&[&format!("find {paths} {options}")], Same::Rows);
        }
    }
    texts().compare_all(
        &[
            "find -name a d",
            "find -type f d",
            "find . > new",
            "find -x",
        ],
        Same::Rows,
    );
}

/// Bytes that make lines of all kinds, and often the same ones.
fn random_text() -> impl Strategy<Value = Vec<u8>> {
    let words = select(vec![
        &b"a"[..],
        b"b",
        b"ab",
        b"A",
        b"\n",
        b"\n",
        b"\n",
        b" ",
        b"\t",
        b"-",
        b"0",
        b"1",
        b"10",
        b".",
        b".5",
        b"\0",
        b"\xff",
        b"\r",
        b"+",
        b"\xc3\xbc",
    ]);
    proptest::collection::vec(words, 0..60).prop_map(|words| words.concat())
}

proptest! {
    // Each case starts 5 programs.
    #![proptest_config(ProptestConfig::with_cases(250))]

    #[test]
    fn random_texts_give_the_same_as_on_linux(
        (first, second) in (random_text(), random_text()),
        order in subsequence(vec!["-r", "-n", "-u"], 0..=3),
        search in subsequence(vec!["-i", "-n", "-v", "-c"], 0..=4),
        wanted in select(vec!["a", "ab", "aba", "B", "-", ".", "0", "", "ü"]),
        count in 1..6_u32,
    ) {
        if !has_gnu_tools() {
            return Ok(());
        }
        // Nothing can fit then, so `grep` on Linux does not even count.
        prop_assume!(!wanted.is_empty() || !search.contains(&"-v"));
        let pair = Pair::new(&[("a", &first), ("b", &second)]);
        let count = count.to_string();
        for (words, same) in [
            ([&["sort"], &order[..], &["a", "b"]].concat(), Same::Bytes),
            ([&["grep", "-F"], &search[..], &["--", wanted, "a", "b"]].concat(), Same::Bytes),
            (vec!["wc", "a", "b"], Same::Words),
            (vec!["head", "-n", &count, "a", "b"], Same::Bytes),
            (vec!["tail", "-n", &count, "a", "b"], Same::Bytes),
        ] {
            pair.compare(&Line { words, input: None, output: None }, same);
        }
    }
}
