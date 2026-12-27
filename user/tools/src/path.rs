//! Taking paths apart. None of this asks the file server.

use alloc::string::String;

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

/// Splits a path into the folder in which its last part lies, and the rest with all `/` at its end.
pub fn split(path: &str) -> (&str, &str) {
    let folder = folder_of(path);
    match path.strip_prefix(folder) {
        Some(rest) if folder.ends_with('/') => (folder, rest),
        _ => (folder, path),
    }
}

/// Returns a path for messages, which begins as the user has written it. `path` lies in a folder
/// whose own path has the length `top`, and which the user has called `argument`.
pub fn shown(argument: &str, top: usize, path: &str) -> String {
    let rest = path.get(top..).unwrap_or_default();
    if rest.is_empty() {
        return argument.into();
    }
    join(argument, rest.trim_start_matches('/'))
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
        for (path, folder, rest) in [
            ("a", ".", "a"),
            ("a/", ".", "a/"),
            ("/a", "/", "a"),
            ("a//b//", "a//", "b//"),
            (".", ".", "."),
        ] {
            assert_eq!(split(path), (folder, rest), "{path}");
        }
        for (argument, top, path, expected) in [
            ("d", 7, "/home/d", "d"),
            ("d/", 7, "/home/d/a/b", "d/a/b"),
            ("d/.", 7, "/home/d/a", "d/./a"),
            ("/", 1, "/a", "/a"),
        ] {
            assert_eq!(shown(argument, top, path), expected);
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
}
