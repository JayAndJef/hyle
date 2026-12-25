//! Taking paths apart. None of this asks the file server.

use alloc::string::String;
use alloc::vec::Vec;

/// Returns the last part of a path, without `/` behind it. `None` if there is no part, as in
/// `/`.
pub fn last_part(path: &str) -> Option<&str> {
    path.split('/').rfind(|part| !part.is_empty())
}

/// Returns whether a path names a folder only by its place: it ends with `.` or `..`, or is
/// only `/`.
pub fn has_no_name(path: &str) -> bool {
    matches!(last_part(path), None | Some("." | ".."))
}

/// Returns the folder in which the last part of a path lies.
pub fn folder_of(path: &str) -> &str {
    let path = path.trim_end_matches('/');
    match path.rfind('/') {
        // With the `/`, so that it also works for `/a`.
        Some(end) => path.get(..=end).unwrap_or("/"),
        None => ".",
    }
}

/// Adds a name to the path of a folder.
pub fn push(path: &mut String, name: &str) {
    if !path.ends_with('/') {
        path.push('/');
    }
    path.push_str(name);
}

/// Returns the path of something in a folder.
pub fn join(folder: &str, name: &str) -> String {
    let mut path = String::from(folder);
    push(&mut path, name);
    path
}

/// Returns the shortest path that begins with `/` and leads to the same place. `start` is the
/// folder in which `path` begins, unless it has a `/` at its start.
///
/// The file server has no links. So this is right for every path that exists.
pub fn from_top(start: &str, path: &str) -> String {
    let start = if path.starts_with('/') { "" } else { start };
    let mut parts: Vec<&str> = Vec::new();
    for part in start.split('/').chain(path.split('/')) {
        match part {
            "" | "." => {}
            ".." => {
                parts.pop();
            }
            name => parts.push(name),
        }
    }
    let mut path = String::from("/");
    for part in parts {
        push(&mut path, part);
    }
    path
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_last_part_is_found() {
        for (path, last, folder) in [
            ("a", Some("a"), "."),
            ("a/", Some("a"), "."),
            ("/a", Some("a"), "/"),
            ("a/b", Some("b"), "a/"),
            ("a//b//", Some("b"), "a//"),
            ("..", Some(".."), "."),
            ("a/.", Some("."), "a/"),
        ] {
            assert_eq!((last_part(path), folder_of(path)), (last, folder), "{path}");
        }
        assert_eq!(
            (last_part("/"), last_part("//"), last_part("")),
            (None, None, None)
        );
        assert!(
            ["/", "//", ".", "./", "a/..//"]
                .into_iter()
                .all(has_no_name)
        );
        assert!(!["a", "...", "../a", "/.a"].into_iter().any(has_no_name));
    }

    #[test]
    fn a_path_from_the_top_has_no_points() {
        for (start, path, whole) in [
            ("/", "a", "/a"),
            ("/home", "a//b/./c/", "/home/a/b/c"),
            ("/home", "..", "/"),
            ("/home/x", "../../../a", "/a"),
            ("/home", "/bin/../b", "/b"),
            ("/home", ".", "/home"),
        ] {
            assert_eq!(from_top(start, path), whole);
        }
    }
}
