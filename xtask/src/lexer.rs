//! Separates Rust source text into code and comments, so that the text checks
//! are not fooled by a word inside a string or a comment.

/// One source file, split by kind of text. Both parts are as long as the
/// original, with everything of the other kinds replaced by spaces, so a
/// position in one is the same position in the file.
pub struct Split {
    /// Everything except comments and the contents of string and character
    /// literals.
    pub code: Vec<char>,
    /// The text of comments, without the comment markers.
    pub comments: Vec<char>,
}

/// Splits `text`.
pub fn split(text: &str) -> Split {
    let source: Vec<char> = text.chars().collect();
    let blank: Vec<char> = source
        .iter()
        .map(|c| if *c == '\n' { '\n' } else { ' ' })
        .collect();
    let mut split = Split {
        code: blank.clone(),
        comments: blank,
    };
    let mut at = 0;
    while at < source.len() {
        let rest = &source[at..];
        let (length, part) = if rest.starts_with(&['/', '/']) {
            let length = rest.iter().position(|c| *c == '\n');
            (length.unwrap_or(rest.len()), Some(&mut split.comments))
        } else if rest.starts_with(&['/', '*']) {
            (block_comment(rest), Some(&mut split.comments))
        } else if let Some(length) = literal(rest, at.checked_sub(1).map(|i| source[i])) {
            (length, None)
        } else {
            (1, Some(&mut split.code))
        };
        if let Some(part) = part {
            part[at..at + length].copy_from_slice(&rest[..length]);
        }
        at += length;
    }
    split
}

/// Returns the length of the block comment `text` starts with. They can nest.
fn block_comment(text: &[char]) -> usize {
    let mut depth = 0;
    let mut at = 0;
    while at < text.len() {
        if text[at..].starts_with(&['/', '*']) {
            depth += 1;
            at += 2;
        } else if text[at..].starts_with(&['*', '/']) {
            depth -= 1;
            at += 2;
            if depth == 0 {
                return at;
            }
        } else {
            at += 1;
        }
    }
    text.len()
}

/// Returns the length of the string or character literal `text` starts with.
/// `before` is the character in front of it.
fn literal(text: &[char], before: Option<char>) -> Option<usize> {
    let in_word = before.is_some_and(|c| c.is_alphanumeric() || c == '_');
    match text.first()? {
        '"' => Some(quoted(text, '"')),
        // A quote starts a character if one follows closely. Otherwise it starts
        // a lifetime, such as `'a`.
        '\'' if text.get(1) == Some(&'\\') || text.get(2) == Some(&'\'') => {
            Some(quoted(text, '\''))
        }
        'r' | 'b' | 'c' if !in_word => {
            let hashes_at = text.iter().position(|c| !matches!(c, 'r' | 'b' | 'c'))?;
            let hashes = text[hashes_at..].iter().take_while(|c| **c == '#').count();
            let quote = hashes_at + hashes;
            if text.get(quote) != Some(&'"') || !text[..hashes_at].contains(&'r') {
                return None;
            }
            let mut end = vec!['"'];
            end.extend(vec!['#'; hashes]);
            let body = quote + 1;
            let length = text[body..].windows(end.len()).position(|w| w == end)?;
            Some(body + length + end.len())
        }
        _ => None,
    }
}

/// Returns the length of the literal that starts and ends with `quote`.
fn quoted(text: &[char], quote: char) -> usize {
    let mut at = 1;
    while at < text.len() {
        match text[at] {
            '\\' => at += 2,
            c if c == quote => return at + 1,
            _ => at += 1,
        }
    }
    text.len()
}

/// Returns the words of `text`, each with its position. A word is a name or a
/// number.
pub fn words(text: &[char]) -> Vec<(usize, String)> {
    let mut words: Vec<(usize, String)> = Vec::new();
    let mut inside = false;
    for (at, c) in text.iter().enumerate() {
        let part = c.is_alphanumeric() || *c == '_';
        match words.last_mut() {
            Some((_, word)) if part && inside => word.push(*c),
            _ if part => words.push((at, c.to_string())),
            _ => {}
        }
        inside = part;
    }
    words
}

/// Returns the line number of position `at`, counted from 1.
pub fn line_of(text: &[char], at: usize) -> usize {
    text.iter().take(at).filter(|c| **c == '\n').count() + 1
}

#[cfg(test)]
mod tests {
    use super::*;

    fn code(text: &str) -> String {
        split(text).code.into_iter().collect()
    }

    #[test]
    fn removes_literals_and_comments() {
        assert_eq!(
            code("a /* b /* c */ d */ e"),
            format!("a{}e", " ".repeat(19))
        );
        assert_eq!(code(r##"a "\"b" c"##), "a       c");
        assert_eq!(code(r###"a r#"b"c"# d"###), format!("a{}d", " ".repeat(10)));
        assert_eq!(code("f('\"', g)"), "f(   , g)");
        assert_eq!(code(r"f('\'', g)"), "f(    , g)");
    }

    #[test]
    fn keeps_lifetimes() {
        assert_eq!(code("fn f<'a>(x: &'a u8)"), "fn f<'a>(x: &'a u8)");
    }

    #[test]
    fn keeps_comment_text() {
        let comments: String = split("a // b").comments.into_iter().collect();
        assert_eq!(comments.trim(), "// b");
    }
}
