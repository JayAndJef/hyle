//! Lists everything the checks take on trust: assumptions in proofs, skipped
//! tests and silenced warnings.
//!
//! A proof with a false assumption still passes, so each one needs a reason that
//! a reader can judge. The scan works on names, so it errs on the side of
//! listing too much.

use std::process::Command;

use crate::Result;
use crate::lexer::{line_of, split, words};
use crate::run::root;
use crate::sources::{self, Source};

/// Names that make a proof tool accept something without proving it. A longer
/// name that starts with one of these counts too, such as `external_body`.
const ASSUMPTIONS: [&str; 6] = ["assume", "any_where", "admit", "stub", "external", "axiom"];

/// Attributes that silence a warning, skip a test or drop a proof duty.
const ATTRIBUTES: [&str; 3] = ["expect", "ignore", "exec_allows_no_decreases_clause"];

/// Files whose changes decide what "correct" means.
const GUARDED: [&str; 37] = [
    "docs/spec",
    "crates/archive/tests",
    "crates/elf/tests",
    "crates/kcore/src/invariants.rs",
    "crates/kcore/tests",
    "crates/kcore/proofs",
    "crates/partitions/tests",
    "crates/settings/tests",
    "user/example/tests",
    "user/system-test",
    "user/ktest",
    "user/log/tests",
    "user/root/tests",
    "user/runtime/tests",
    "user/clock/tests",
    "user/init/tests",
    "user/shell/tests",
    "user/tools/tests",
    "user/edit/tests",
    "user/files/tests",
    "user/pipes/tests",
    "user/pci/tests",
    "user/disk/tests",
    "user/nvme/tests",
    "user/stick/tests",
    "user/stick-disk/tests",
    "user/usb/tests",
    "user/virtio-net/tests",
    "user/keyboard/tests",
    "user/power/tests",
    "user/random/tests",
    "user/net/tests",
    "user/screen/tests",
    "user/terminal/tests",
    "user/unix/posix",
    "user/unix/scripts",
    "user/unix/tests",
];

/// Where unsafe code may be. In every folder that starts with the first text, only files
/// that end with one of the others may contain it. If there are no others, none may.
const UNSAFE: [(&str, &[&str]); 30] = [
    ("crates", &["mem.rs"]),
    ("user/root", &["window.rs"]),
    (
        "user/runtime",
        &[
            "buffer.rs",
            "heap.rs",
            "kernel.rs",
            "memory.rs",
            "stack.rs",
            "start.rs",
        ],
    ),
    ("user/system-test", &["forbidden.rs", "system_test/main.rs"]),
    ("user/log", &[]),
    ("user/clock", &[]),
    // It reads the archive, which the root program has put into its memory.
    ("user/init", &["bin/init.rs"]),
    ("user/shell", &[]),
    ("user/tools", &[]),
    // One of its tests limits the memory, with an allocator of its own.
    ("user/edit", &["edit/memory.rs"]),
    // The trait for a disk in the library `redoxfs` demands the word. The functions do nothing
    // that is unsafe, and only pass calls on.
    ("user/files", &["bin/redox_disk.rs"]),
    ("user/pipes", &[]),
    ("user/pci", &[]),
    ("user/block-server", &[]),
    ("user/disk", &[]),
    ("user/nvme", &[]),
    ("user/stick", &[]),
    ("user/stick-common", &[]),
    ("user/stick-disk", &[]),
    ("user/usb", &[]),
    ("user/driver-clock", &[]),
    ("user/virtio", &[]),
    ("user/virtio-net", &[]),
    ("user/keyboard", &[]),
    ("user/net", &[]),
    ("user/power", &[]),
    // The two instructions for random numbers.
    ("user/random", &["bin/processor.rs"]),
    ("user/screen", &[]),
    // One of its tests counts the memory, with an allocator of its own.
    ("user/terminal", &["server/memory.rs"]),
    // The memory of the C program, to which the library passes addresses, and the start of it. The
    // tests pass addresses as such a program does.
    (
        "user/unix",
        &["src/caller.rs", "src/start.rs", "layer/memory.rs"],
    ),
];

/// One thing taken on trust.
#[derive(Debug, PartialEq, Eq)]
struct Entry {
    /// File and line.
    place: String,
    /// The line that asks for trust.
    what: String,
    /// The written reason, or what is wrong.
    reason: Result<String>,
}

/// Prints every entry, then the guarded files changed since the last milestone.
///
/// # Errors
/// Fails if an entry is not acceptable or git fails.
pub fn print_report() -> Result {
    for entry in entries()? {
        let reason = match &entry.reason {
            Ok(reason) => reason.clone(),
            Err(problem) => format!("ERROR {problem}"),
        };
        println!("{}: {}\n    {reason}", entry.place, entry.what);
    }
    println!("{}", guarded_changes()?);
    check().map(drop)
}

/// Checks that every entry has a reason.
///
/// # Errors
/// Lists the entries that are not acceptable.
pub fn check() -> Result<String> {
    let entries = entries()?;
    let problems: Vec<String> = entries
        .iter()
        .filter_map(|entry| {
            let problem = entry.reason.as_ref().err()?;
            Some(format!("{}: {problem}: `{}`", entry.place, entry.what))
        })
        .collect();
    if problems.is_empty() {
        Ok(format!("listed: {}, all with a reason", entries.len()))
    } else {
        Err(problems.join("\n  "))
    }
}

/// Collects the entries of all new code and of the lint settings.
fn entries() -> Result<Vec<Entry>> {
    let mut found: Vec<Entry> = sources::rust()?.iter().flat_map(entries_in).collect();
    found.extend(sources::manifests()?.iter().flat_map(allowed_lints));
    Ok(found)
}

/// Collects the entries of one Rust file.
fn entries_in(source: &Source) -> Vec<Entry> {
    let text: Vec<char> = source.text.chars().collect();
    let split = split(&source.text);
    let lines: Vec<&str> = source.text.lines().collect();
    let attributes = attributes(&split.code);
    let safe = UNSAFE
        .iter()
        .find(|(folder, _)| source.path.starts_with(folder))
        .filter(|(_, files)| !files.iter().any(|file| source.path.ends_with(file)));
    let mut found: Vec<(usize, Result<String>)> = Vec::new();
    for (at, word) in words(&split.code) {
        let inside = attributes
            .iter()
            .find(|(from, to)| (*from..*to).contains(&at));
        let trusted = ASSUMPTIONS.iter().any(|name| word.starts_with(name));
        // `assume_init` is an unsafe call, which needs a SAFETY comment instead.
        let reason = if trusted && !word.starts_with("assume_init") {
            reason_above(&lines[..line_of(&text, at) - 1], "//")
        } else if let ("unsafe", Some((_, files))) = (word.as_str(), safe) {
            Err(match files {
                [] => "this folder has no unsafe code".to_owned(),
                _ => format!("unsafe code belongs in {}", files.join(", ")),
            })
        } else if let Some((from, to)) = inside {
            if word == "allow" {
                Err("use `expect`, which reports when it is no longer needed".to_owned())
            } else if ATTRIBUTES.contains(&word.as_str()) {
                reason_in_attribute(&text[*from..*to], &split.code[*from..*to])
            } else {
                continue;
            }
        } else {
            continue;
        };
        // This counts from the start of the file, so only words that matter get here.
        let line = line_of(&text, at);
        if found.last().is_none_or(|(last, _)| *last != line) {
            found.push((line, reason));
        }
    }
    found
        .into_iter()
        .map(|(line, reason)| Entry {
            place: format!("{}:{line}", source.path.display()),
            what: lines[line - 1].trim().to_owned(),
            reason,
        })
        .collect()
}

/// Returns where each attribute starts and ends.
fn attributes(code: &[char]) -> Vec<(usize, usize)> {
    let mut found = Vec::new();
    let mut at = 0;
    while at < code.len() {
        let open = code[at..].iter().position(|c| *c == '#').map(|i| at + i);
        let Some(start) = open else { break };
        let mut depth = 0;
        let mut end = start + 1;
        while end < code.len() {
            match code[end] {
                '[' => depth += 1,
                ']' => depth -= 1,
                '!' | ' ' | '\n' => {}
                _ if depth == 0 => break,
                _ => {}
            }
            end += 1;
            if depth == 0 && code[end - 1] == ']' {
                found.push((start, end));
                break;
            }
        }
        at = end;
    }
    found
}

/// Returns the string after `reason =` or `ignore =` in one attribute. `code` is
/// the same attribute without the contents of strings.
fn reason_in_attribute(text: &[char], code: &[char]) -> Result<String> {
    let missing = || "no reason given".to_owned();
    let (at, word) = words(code)
        .into_iter()
        .find(|(at, word)| {
            let next = code[at + word.len()..].iter().find(|c| !c.is_whitespace());
            matches!(word.as_str(), "reason" | "ignore") && next == Some(&'=')
        })
        .ok_or_else(missing)?;
    let after: String = text[at + word.len()..].iter().collect();
    let reason = after.split('"').nth(1).unwrap_or_default().trim();
    if reason.is_empty() {
        Err(missing())
    } else {
        Ok(reason.to_owned())
    }
}

/// Returns the `TRUST:` comment directly above, joined into one line. `marker`
/// starts a comment.
fn reason_above(above: &[&str], marker: &str) -> Result<String> {
    let mut comment: Vec<&str> = above
        .iter()
        .rev()
        .map_while(|line| line.trim_start().strip_prefix(marker))
        .map(str::trim)
        .collect();
    comment.reverse();
    match comment.join(" ").split_once("TRUST:") {
        Some((_, reason)) if !reason.trim().is_empty() => Ok(reason.trim().to_owned()),
        _ => Err("no `TRUST:` comment directly above".to_owned()),
    }
}

/// Finds lints that a `Cargo.toml` turns off.
fn allowed_lints(manifest: &Source) -> Vec<Entry> {
    let lines: Vec<&str> = manifest.text.lines().collect();
    lines
        .iter()
        .enumerate()
        .filter(|(_, line)| line.contains("\"allow\"") && !line.trim_start().starts_with('#'))
        .map(|(index, line)| Entry {
            place: format!("{}:{}", manifest.path.display(), index + 1),
            what: line.trim().to_owned(),
            reason: reason_above(&lines[..index], "#"),
        })
        .collect()
}

/// Describes which guarded files changed since the last `milestone/` tag. Files
/// with tests or proofs next to the code count as guarded too.
fn guarded_changes() -> Result<String> {
    let tags = git(&[
        "tag",
        "--merged",
        "HEAD",
        "--sort=-creatordate",
        "--list",
        "milestone/*",
    ])?;
    let Some(last) = tags.lines().next() else {
        return Ok("No milestone tag found, so spec and test changes are not listed.".to_owned());
    };
    let mixed: Vec<String> = sources::rust()?
        .into_iter()
        .filter(|s| s.text.contains("cfg(test)") || s.text.contains("cfg(kani)"))
        .map(|s| s.path.display().to_string())
        .collect();
    let paths = || GUARDED.into_iter().chain(mixed.iter().map(String::as_str));
    let changed: Vec<&str> = ["diff", "--stat", last, "--"]
        .into_iter()
        .chain(paths())
        .collect();
    let untracked: Vec<&str> = ["ls-files", "--others", "--exclude-standard", "--"]
        .into_iter()
        .chain(paths())
        .collect();
    let changes = git(&changed)? + &git(&untracked)?;
    Ok(if changes.is_empty() {
        format!("No spec, invariant, test or proof changed since {last}.")
    } else {
        format!("Files with specs, invariants, tests or proofs changed since {last}:\n{changes}")
    })
}

/// Runs git and returns what it prints.
fn git(args: &[&str]) -> Result<String> {
    let output = Command::new("git")
        .args(args)
        .current_dir(root())
        .output()
        .map_err(|e| format!("cannot start git: {e}"))?;
    if output.status.success() {
        Ok(String::from_utf8_lossy(&output.stdout).into_owned())
    } else {
        Err(String::from_utf8_lossy(&output.stderr).trim().to_owned())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Returns, for each entry in `text`, whether it is acceptable.
    fn verdicts(text: &str) -> Vec<bool> {
        let source = Source {
            path: "kernel/a.rs".into(),
            text: text.to_owned(),
        };
        entries_in(&source)
            .iter()
            .map(|e| e.reason.is_ok())
            .collect()
    }

    #[test]
    fn assumptions_need_a_comment_above() {
        for code in [
            "kani::assume(x > 0);",
            "use kani::assume as given;",
            "Some(false).map(kani::assume);",
            "g('\"', kani::any_where(f));",
            "#[verifier::external]",
            "#[verifier(external_body)]",
            "#[stub(a, b)]",
            "broadcast axiom fn a();",
        ] {
            assert_eq!(verdicts(code), [false], "{code}");
            assert_eq!(
                verdicts(&format!("// TRUST: because.\n{code}")),
                [true],
                "{code}"
            );
        }
    }

    #[test]
    fn skipped_tests_need_a_reason() {
        for code in [
            "#[ignore]",
            "#[test] #[ignore] fn a() {}",
            "#[cfg_attr(miri, ignore)]",
            "#[ignore] // slow\nfn a() { let _x = \"not a reason\"; }",
            "/* c */ #[expect(dead_code)]",
            "#[expect(dead_code, reason = \"\")]",
        ] {
            assert_eq!(verdicts(code), [false], "{code}");
        }
        assert_eq!(verdicts("#[ignore = \"slow\"]"), [true]);
        assert_eq!(verdicts("#[cfg_attr(miri, ignore = \"slow\")]"), [true]);
        assert_eq!(
            verdicts("#![expect(\n    dead_code,\n    reason = \"used in M2\"\n)]"),
            [true]
        );
    }

    #[test]
    fn allow_is_never_acceptable() {
        assert_eq!(
            verdicts("#![allow(dead_code, reason = \"because\")]"),
            [false]
        );
        assert_eq!(
            verdicts("macro_rules! m { () => { #[allow(x)] fn a() {} } }"),
            [false]
        );
    }

    #[test]
    fn ordinary_code_is_not_listed() {
        assert!(
            verdicts("let x = \"assume(\"; // kani::assume\nresult.expect(y); allow(z);")
                .is_empty()
        );
    }

    #[test]
    fn unsafe_code_belongs_in_few_files() {
        let source = |path: &str| Source {
            path: path.into(),
            text: "unsafe { f() }".to_owned(),
        };
        assert_eq!(entries_in(&source("crates/kcore/src/tree.rs")).len(), 1);
        assert!(entries_in(&source("crates/kcore/src/mem.rs")).is_empty());
        assert_eq!(entries_in(&source("user/runtime/src/mem.rs")).len(), 1);
        assert!(entries_in(&source("user/runtime/src/buffer.rs")).is_empty());
        assert!(entries_in(&source("user/ktest/src/lib.rs")).is_empty());
        assert_eq!(entries_in(&source("user/log/src/bin/server.rs")).len(), 1);
    }

    #[test]
    fn a_disabled_lint_needs_a_reason() {
        let manifest = |text: &str| Source {
            path: "Cargo.toml".into(),
            text: text.to_owned(),
        };
        assert!(allowed_lints(&manifest("a = \"allow\""))[0].reason.is_err());
        assert!(
            allowed_lints(&manifest("# TRUST: b.\na = \"allow\""))[0]
                .reason
                .is_ok()
        );
    }
}
