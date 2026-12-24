//! Checks the parts of `docs/style.md` that a program can check.

use crate::Result;
use crate::lexer::split;
use crate::sources::{self, Source};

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
    for page in &pages {
        problems.extend(problems_in(page, &without_code_blocks(&page.text)));
    }
    for file in &code {
        let comments: String = split(&file.text).comments.into_iter().collect();
        problems.extend(problems_in(file, &comments));
    }
    if problems.is_empty() {
        Ok(format!("{} files", pages.len() + code.len()))
    } else {
        Err(problems.join("\n  "))
    }
}

/// Describes each line of `text`, taken from `source`, that has a filler word.
fn problems_in(source: &Source, text: &str) -> Vec<String> {
    text.lines()
        .enumerate()
        .filter_map(|(index, line)| {
            let word = filler_in(line)?;
            let path = source.path.display();
            Some(format!("{path}:{}: filler word `{word}`", index + 1))
        })
        .collect()
}

/// Empties the lines of a page that are inside a fenced code block.
fn without_code_blocks(page: &str) -> String {
    let mut inside = false;
    page.lines()
        .map(|line| {
            let fence = line.trim_start().starts_with("```");
            inside ^= fence;
            if inside || fence {
                "\n".to_owned()
            } else {
                format!("{line}\n")
            }
        })
        .collect()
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
