//! Checks the parts of `docs/style.md` that a program can check.

use crate::Result;
use crate::sources;

/// Words that add nothing, or claim something without evidence.
const FILLER: [&str; 12] = [
    "simply",
    "just",
    "robust",
    "seamless",
    "seamlessly",
    "obviously",
    "basically",
    "easily",
    "leverage",
    "leverages",
    "utilize",
    "utilizes",
];

/// Looks for filler words in documentation pages and Rust comments. Text inside
/// backticks or double quotes is exempt, so a page can talk about a word.
///
/// # Errors
/// Lists each filler word with its file and line.
pub fn check() -> Result<String> {
    let mut problems = Vec::new();
    let pages = sources::markdown()?;
    let code = sources::rust()?;
    for (source, comments_only) in pages
        .iter()
        .map(|s| (s, false))
        .chain(code.iter().map(|s| (s, true)))
    {
        let mut in_block = false;
        for (index, line) in source.text.lines().enumerate() {
            if !comments_only && line.trim_start().starts_with("```") {
                in_block = !in_block;
            }
            let text = match (comments_only, line.trim_start().strip_prefix("//")) {
                (true, Some(comment)) => comment,
                (true, None) => continue,
                (false, _) if in_block => continue,
                (false, _) => line,
            };
            if let Some(word) = filler_in(text) {
                problems.push(format!(
                    "{}:{}: filler word `{word}`",
                    source.path.display(),
                    index + 1
                ));
            }
        }
    }
    if problems.is_empty() {
        Ok(format!("{} files", pages.len() + code.len()))
    } else {
        Err(problems.join("\n  "))
    }
}

/// Returns the first filler word in `line` outside backticks and quotes.
fn filler_in(line: &str) -> Option<&'static str> {
    line.split(['`', '"'])
        .step_by(2)
        .flat_map(|part| part.split(|c: char| !c.is_alphabetic()))
        .find_map(|word| FILLER.into_iter().find(|f| f.eq_ignore_ascii_case(word)))
}

#[cfg(test)]
mod tests {
    use super::filler_in;

    #[test]
    fn finds_filler_words() {
        assert_eq!(filler_in("Simply call it."), Some("simply"));
        assert_eq!(filler_in("An adjusted value."), None);
    }

    #[test]
    fn ignores_quoted_words() {
        assert_eq!(filler_in("Avoid `just` and \"simply\"."), None);
    }
}
