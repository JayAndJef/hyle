//! Checks the pictures in the pages that are written as text, in blocks ```` ```mermaid ````, and
//! the library that draws them. `docs/style.md` says how to write such a block.
//!
//! Only the library knows its whole language, and it runs only in a browser. So this finds the
//! mistakes that a program can see without it. Whether a picture is drawn, whether its texts
//! overlap and whether it is true, somebody has to look at.

use std::fs;

use crate::Result;
use crate::run::{command, logged, root, work_dir};
use crate::sources::{self, Source};

/// The library, version 11.17.2. It comes from the package `mermaid` of the npm registry, and is
/// the file `dist/mermaid.min.js` there. `docs/decisions/index.md` says why it is here.
const LIBRARY: &str = "docs/pictures/mermaid.min.js";

/// Its SHA-256.
const LIBRARY_SHA256: &str = "581ed7d74bd9048d0e3a91363927d72ef22942d7722546b27f7cc29e35390eb8";

/// The page that names the hash too, for whoever wants to compare it with the package.
const DECISIONS: &str = "docs/decisions/index.md";

/// The kinds of pictures in which the site knows the colours of its themes. The library has
/// more. Whoever needs one adds it here, and looks at it in a light and in a dark theme.
const KINDS: [&str; 2] = ["flowchart", "sequenceDiagram"];

/// The ways in which a flowchart can run.
const DIRECTIONS: [&str; 5] = ["TB", "TD", "BT", "LR", "RL"];

/// The most participants of a sequence. With more, the texts get too small.
const MAX_PARTICIPANTS: usize = 5;

/// Checks all blocks and the library. Returns how many blocks there are.
///
/// # Errors
/// Lists each mistake with its file and line, or says that the library is another one.
pub fn check() -> Result<usize> {
    let mut count = 0;
    let mut problems = Vec::new();
    for page in &sources::markdown()? {
        let blocks = blocks(&page.text);
        count += blocks.len();
        problems.extend(blocks.iter().flat_map(|block| describe(page, block)));
    }
    if !problems.is_empty() {
        return Err(problems.join("\n  "));
    }
    check_library()?;
    Ok(count)
}

/// Checks that the library is the one that somebody has looked at.
fn check_library() -> Result {
    let sums = work_dir()?.join("mermaid.sha256");
    fs::write(&sums, format!("{LIBRARY_SHA256}  {LIBRARY}\n"))
        .map_err(|e| format!("cannot write {}: {e}", sums.display()))?;
    logged(
        "docs-mermaid",
        command("sha256sum", &["--check"]).arg(&sums),
    )
    .map_err(|_| format!("{LIBRARY}: its hash is not the one in xtask/src/mermaid.rs"))?;
    let page = root().join(DECISIONS);
    let page =
        fs::read_to_string(&page).map_err(|e| format!("cannot read {}: {e}", page.display()))?;
    if page.contains(LIBRARY_SHA256) {
        Ok(())
    } else {
        Err(format!("{DECISIONS}: the hash of {LIBRARY} is missing"))
    }
}

/// A picture in a page.
#[derive(Debug)]
struct Block<'a> {
    /// The line with the fence at its start, from 1 on.
    line: usize,
    /// The last line with text before it.
    before: Option<&'a str>,
    /// Its lines, without the fences.
    lines: Vec<&'a str>,
    /// Whether there is a fence at its end.
    is_closed: bool,
}

/// Finds the pictures in a page.
fn blocks(page: &str) -> Vec<Block<'_>> {
    let mut found = Vec::new();
    let mut before = None;
    let mut lines = page.lines().enumerate();
    while let Some((index, line)) = lines.next() {
        let Some(name) = line.trim_start().strip_prefix("```") else {
            if !line.trim().is_empty() {
                before = Some(line);
            }
            continue;
        };
        let mut block = Block {
            line: index + 1,
            before,
            lines: Vec::new(),
            is_closed: false,
        };
        // Blocks of all other kinds are read too, because one can show how a picture is written.
        let fence = &line[..line.len() - name.trim_start_matches('`').len()];
        for (_, line) in lines.by_ref() {
            if line.trim_end() == fence {
                block.is_closed = true;
                break;
            }
            block.lines.push(line);
        }
        before = Some(line);
        if fence.trim_start() == "```" && name.trim() == "mermaid" {
            found.push(block);
        }
    }
    found
}

/// Describes the mistakes in a picture of `page`.
fn describe(page: &Source, block: &Block<'_>) -> Vec<String> {
    let place = format!("{}:{}", page.path.display(), block.line);
    mistakes(block)
        .iter()
        .map(|mistake| format!("{place}: {mistake}"))
        .collect()
}

/// Returns the mistakes in a picture.
fn mistakes(block: &Block<'_>) -> Vec<String> {
    let mut found = Vec::new();
    if !block.is_closed {
        found.push("the picture has no end".to_owned());
    }
    if block.before.is_none_or(|line| line.starts_with('#')) {
        found.push("a sentence before the picture must say what to look at".to_owned());
    }
    // Comments begin with `%%`.
    let mut lines = { block.lines.iter() }
        .map(|line| line.trim())
        .filter(|line| !line.is_empty() && !line.starts_with("%%"));
    let Some(first) = lines.next() else {
        found.push("the picture is empty".to_owned());
        return found;
    };
    let mut words = first.split_whitespace();
    let kind = words.next().unwrap_or_default();
    if !KINDS.contains(&kind) {
        let kinds = KINDS.join("` or `");
        found.push(format!("a picture begins with `{kinds}`, and not `{kind}`"));
        return found;
    }
    let rest: Vec<&str> = words.collect();
    let is_right = match rest.as_slice() {
        [] => kind != "flowchart",
        [direction] => kind == "flowchart" && DIRECTIONS.contains(direction),
        _ => false,
    };
    if !is_right {
        found.push(format!("`{first}` is no start of a picture"));
    }
    let lines: Vec<&str> = lines.collect();
    if lines.is_empty() {
        found.push("the picture is empty".to_owned());
    }
    if kind == "flowchart" {
        found.extend(mistakes_in_flowchart(&lines));
    } else {
        let is_participant = |line: &&&str| line.starts_with("participant ");
        if lines.iter().filter(is_participant).count() > MAX_PARTICIPANTS {
            found.push(format!("more than {MAX_PARTICIPANTS} participants"));
        }
    }
    found
}

/// Returns the mistakes in the lines of a flowchart: what is opened must be closed.
fn mistakes_in_flowchart(lines: &[&str]) -> Vec<String> {
    let mut found = Vec::new();
    for line in lines {
        // Brackets within quotes are text.
        let outside: String = line.split('"').step_by(2).collect();
        let count = |character| outside.matches(character).count();
        let pairs = [('[', ']'), ('(', ')'), ('{', '}')];
        let is_open = pairs
            .iter()
            .any(|(open, close)| count(*open) != count(*close));
        if is_open || line.matches('"').count() % 2 == 1 {
            found.push(format!("a bracket or quote is not closed: `{line}`"));
        }
    }
    let starts = lines.iter().filter(|line| line.starts_with("subgraph"));
    let ends = lines.iter().filter(|line| **line == "end");
    if starts.count() != ends.count() {
        found.push("each `subgraph` needs an `end`".to_owned());
    }
    found
}

#[cfg(test)]
mod tests {
    use super::{blocks, mistakes};

    /// Returns the mistakes in all pictures of a page.
    fn check(page: &str) -> Vec<String> {
        blocks(page).iter().flat_map(mistakes).collect()
    }

    /// Returns the mistakes in a picture with this text, in a page without others.
    fn picture(text: &str) -> Vec<String> {
        check(&format!("Look at this:\n\n```mermaid\n{text}\n```\n"))
    }

    #[test]
    fn right_pictures_pass() {
        assert!(picture("flowchart LR\n    a[\"One (1)\"] -->|\"x\"| b((Two))").is_empty());
        assert!(picture("flowchart TB\n    subgraph s\n    a --> b\n    end").is_empty());
        assert!(picture("%% A comment\nsequenceDiagram\n    A->>B: hello").is_empty());
    }

    #[test]
    fn finds_an_empty_picture() {
        for text in ["", "%% nothing", "flowchart LR", "sequenceDiagram\n\n"] {
            assert_eq!(picture(text), ["the picture is empty"], "{text}");
        }
    }

    #[test]
    fn finds_a_wrong_start() {
        for text in [
            "flowchrt LR\na --> b",
            "flowchart\na --> b",
            "flowchart XY\na --> b",
            "sequenceDiagram LR\nA->>B: x",
            "a --> b",
        ] {
            assert_eq!(picture(text).len(), 1, "{text}");
        }
    }

    #[test]
    fn finds_what_is_not_closed() {
        for text in ["a[One --> b", "a[\"One] --> b", "subgraph s\na --> b"] {
            assert_eq!(picture(&format!("flowchart LR\n{text}")).len(), 1, "{text}");
        }
        let page = "Look:\n```mermaid\nflowchart LR\na --> b\n";
        assert_eq!(check(page), ["the picture has no end"]);
    }

    #[test]
    fn finds_too_many_participants() {
        let people = |count| "participant A\n".repeat(count);
        assert!(picture(&format!("sequenceDiagram\n{}", people(5))).is_empty());
        assert_eq!(
            picture(&format!("sequenceDiagram\n{}", people(6))),
            ["more than 5 participants"]
        );
    }

    #[test]
    fn a_heading_alone_is_no_introduction() {
        let block = "```mermaid\nflowchart LR\na --> b\n```\n";
        assert_eq!(check(block).len(), 1);
        assert_eq!(check(&format!("## Title\n\n{block}")).len(), 1);
        assert!(check(&format!("## Title\n\nLook at a:\n\n{block}")).is_empty());
    }

    #[test]
    fn other_blocks_and_examples_do_not_count() {
        assert!(blocks("```text\nflowchart\n```\n").is_empty());
        let example = "````markdown\n```mermaid\nnothing\n```\n````\n";
        assert!(blocks(example).is_empty());
        let both = format!("{example}Look:\n```mermaid\nnothing\n```\n");
        let found = blocks(&both);
        assert_eq!(
            found.iter().map(|block| block.line).collect::<Vec<_>>(),
            [7]
        );
    }
}
