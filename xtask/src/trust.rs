//! Lists everything the checks take on trust: assumptions in proofs, skipped
//! tests and silenced warnings.
//!
//! A proof with a false assumption still passes, so each one needs a reason that
//! a reader can judge.

use std::process::Command;

use crate::Result;
use crate::run::root;
use crate::sources::{self, Source};

/// Code that makes a proof tool accept something without proving it.
const ASSUMPTIONS: [&str; 8] = [
    "assume(",
    "any_where(",
    "admit(",
    "assume_specification",
    "external_body",
    "external_fn_specification",
    "kani::stub",
    "stub_verified",
];

/// Attributes that silence a warning or skip a test.
const ATTRIBUTES: [&str; 6] = [
    "#[allow",
    "#![allow",
    "#[expect",
    "#![expect",
    "#[ignore",
    "#![ignore",
];

/// Files whose changes decide what "correct" means.
const GUARDED: [&str; 4] = [
    "docs/spec",
    "crates/kcore/src/invariants.rs",
    "crates/kcore/tests",
    "user/ktest",
];

/// One thing taken on trust.
#[derive(Debug, PartialEq, Eq)]
struct Entry {
    /// File and line.
    place: String,
    /// The code that asks for trust.
    what: String,
    /// The written reason, if there is one.
    reason: Option<String>,
}

/// Prints every entry, then the guarded files changed since the last milestone.
///
/// # Errors
/// Fails if an entry has no reason.
pub fn print_report() -> Result {
    for entry in entries()? {
        let reason = entry.reason.as_deref().unwrap_or("ERROR no reason given");
        println!("{}: {}\n    {reason}", entry.place, entry.what);
    }
    println!("{}", guarded_changes()?);
    check().map(drop)
}

/// Checks that every entry has a reason.
///
/// # Errors
/// Lists the entries without one.
pub fn check() -> Result<String> {
    let entries = entries()?;
    let missing: Vec<String> = entries
        .iter()
        .filter(|entry| entry.reason.is_none())
        .map(|entry| format!("{}: no reason given for `{}`", entry.place, entry.what))
        .collect();
    if missing.is_empty() {
        Ok(format!(
            "assumptions listed: {}, all with a reason",
            entries.len()
        ))
    } else {
        Err(missing.join("\n  "))
    }
}

/// Collects the entries of all new code.
fn entries() -> Result<Vec<Entry>> {
    Ok(sources::rust()?.iter().flat_map(entries_in).collect())
}

/// Collects the entries of one file.
fn entries_in(source: &Source) -> Vec<Entry> {
    let lines: Vec<&str> = source.text.lines().collect();
    let mut found = Vec::new();
    for (index, line) in lines.iter().enumerate() {
        let code = line.trim_start();
        if code.starts_with("//") {
            continue;
        }
        let reason = if ATTRIBUTES.iter().any(|a| code.starts_with(a)) {
            reason_in_attribute(lines.get(index..).unwrap_or_default())
        } else if ASSUMPTIONS
            .iter()
            .any(|a| contains_word(&without_strings(code), a))
        {
            reason_in_comment(lines.get(..index).unwrap_or_default())
        } else {
            continue;
        };
        found.push(Entry {
            place: format!("{}:{}", source.path.display(), index + 1),
            what: code.to_owned(),
            reason,
        });
    }
    found
}

/// Returns `code` with the contents of its string literals removed.
fn without_strings(code: &str) -> String {
    code.replace("\\\"", "").split('"').step_by(2).collect()
}

/// Reports whether `code` contains `marker` other than as the end of a longer
/// name.
fn contains_word(code: &str, marker: &str) -> bool {
    code.match_indices(marker)
        .any(|(at, _)| !code[..at].ends_with(|c: char| c.is_alphanumeric() || c == '_'))
}

/// Returns the text between the first pair of quotes after `=`, up to the end of
/// the attribute that starts on the first line.
fn reason_in_attribute(lines: &[&str]) -> Option<String> {
    let mut attribute = String::new();
    for line in lines {
        attribute.push_str(line.trim());
        if line.trim_end().ends_with(']') {
            break;
        }
    }
    let text = attribute.split_once('=')?.1.split('"').nth(1)?;
    (!text.trim().is_empty()).then(|| text.to_owned())
}

/// Returns the `// TRUST:` comment directly above, joined into one line.
fn reason_in_comment(above: &[&str]) -> Option<String> {
    let comment: Vec<&str> = above
        .iter()
        .rev()
        .map_while(|line| line.trim_start().strip_prefix("//"))
        .map(str::trim)
        .collect();
    let comment = comment.into_iter().rev().collect::<Vec<_>>().join(" ");
    let reason = comment.split_once("TRUST:")?.1.trim();
    (!reason.is_empty()).then(|| reason.to_owned())
}

/// Describes which guarded files changed since the last `milestone/` tag.
fn guarded_changes() -> Result<String> {
    let last = git(&["describe", "--tags", "--abbrev=0", "--match", "milestone/*"]);
    let Ok(last) = last else {
        return Ok(
            "No milestone tag yet, so there are no spec or test changes to list.".to_owned(),
        );
    };
    let last = last.trim();
    let mut args = vec!["diff", "--stat", last, "--"];
    args.extend(GUARDED);
    let changes = git(&args)?;
    Ok(if changes.is_empty() {
        format!("No spec, invariant or test changed since {last}.")
    } else {
        format!("Specs, invariants and tests changed since {last}:\n{changes}")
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

    fn reasons(text: &str) -> Vec<Option<String>> {
        let source = Source {
            path: "a.rs".into(),
            text: text.to_owned(),
        };
        entries_in(&source).into_iter().map(|e| e.reason).collect()
    }

    #[test]
    fn an_assumption_needs_a_comment() {
        assert_eq!(reasons("kani::assume(x > 0);"), [None]);
        assert_eq!(
            reasons("// TRUST: callers check\n// this first.\nkani::assume(x > 0);"),
            [Some("callers check this first.".to_owned())]
        );
    }

    #[test]
    fn an_attribute_needs_a_reason() {
        assert_eq!(reasons("#[ignore]\nfn a() {}"), [None]);
        assert_eq!(
            reasons("#[expect(\n    dead_code,\n    reason = \"used in M2\"\n)]"),
            [Some("used in M2".to_owned())]
        );
    }

    #[test]
    fn text_in_strings_is_ignored() {
        assert!(reasons("let x = \"assume(\";").is_empty());
    }

    #[test]
    fn similar_names_are_not_assumptions() {
        assert!(reasons("let x = is_assume(1);").is_empty());
    }
}
