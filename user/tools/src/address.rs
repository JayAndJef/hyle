//! Addresses in the web. None of this asks anybody.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use core::num::NonZeroU16;

use protocol::network::is_name;

/// The port of a web server if the address names none.
const USUAL_PORT: NonZeroU16 = NonZeroU16::new(80).unwrap();

/// Where a page is, such as `http://10.0.2.2:8080/a?b`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Address {
    /// The name or address of the computer, as [`is_name`] allows it.
    pub host: String,
    /// The port there.
    pub port: NonZeroU16,
    /// The rest, with `/` at its start. It has only visible characters of ASCII, so it cannot
    /// end a line of the request.
    pub path: String,
}

/// Why something is no such address.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Wrong {
    /// It begins with `https:`.
    Encrypted,
    /// It begins with the name of another protocol.
    OtherProtocol,
    /// The computer, the port or a character is wrong.
    Invalid,
}

impl Address {
    /// Reads what somebody has typed. `http://` can be missing.
    pub fn read(text: &str) -> Result<Self, Wrong> {
        let rest = match text.split_once("://") {
            Some((protocol, rest)) if !protocol.contains(['/', '?', '#']) => {
                check_protocol(protocol)?;
                rest
            }
            _ => text,
        };
        Self::without_protocol(rest)
    }

    /// Reads the part behind `http://`.
    fn without_protocol(text: &str) -> Result<Self, Wrong> {
        let text = without_mark(text);
        let end = text.find(['/', '?']).unwrap_or(text.len());
        let (computer, path) = text.split_at_checked(end).ok_or(Wrong::Invalid)?;
        let (host, port) = match computer.split_once(':') {
            Some((host, port)) => (host, read_port(port).ok_or(Wrong::Invalid)?),
            None => (computer, USUAL_PORT),
        };
        if !is_name(host.as_bytes()) {
            return Err(Wrong::Invalid);
        }
        let slash = if path.starts_with('/') { "" } else { "/" };
        Ok(Self {
            host: host.into(),
            port,
            path: encoded(&format!("{slash}{path}"))?,
        })
    }

    /// Returns where a link on this page leads. It can leave out everything that stays the same.
    pub fn follow(&self, link: &str) -> Result<Self, Wrong> {
        let link = without_mark(link);
        if let Some(rest) = link.strip_prefix("//") {
            return Self::without_protocol(rest);
        }
        if let Some((protocol, rest)) = link.split_once(':')
            && is_protocol(protocol)
        {
            check_protocol(protocol)?;
            let rest = rest.strip_prefix("//").ok_or(Wrong::Invalid)?;
            return Self::without_protocol(rest);
        }
        let (own, own_question) = split_question(&self.path);
        let (path, question) = split_question(link);
        let path = if path.is_empty() {
            let question = if question.is_empty() {
                own_question
            } else {
                question
            };
            format!("{own}{question}")
        } else {
            let folder = if path.starts_with('/') {
                ""
            } else {
                own.rsplit_once('/').map_or("", |(folder, _)| folder)
            };
            let slash = if path.starts_with('/') { "" } else { "/" };
            let path = without_dots(&format!("{folder}{slash}{path}"));
            format!("{path}{question}")
        };
        Ok(Self {
            path: encoded(&path)?,
            ..self.clone()
        })
    }

    /// Returns how a request names the computer.
    pub fn computer(&self) -> String {
        if self.port == USUAL_PORT {
            self.host.clone()
        } else {
            format!("{}:{}", self.host, self.port)
        }
    }
}

/// Cuts off the name of a place within a page, which only a browser needs.
fn without_mark(text: &str) -> &str {
    text.split_once('#').map_or(text, |(before, _)| before)
}

/// Splits a path before its first `?`.
fn split_question(path: &str) -> (&str, &str) {
    let end = path.find('?').unwrap_or(path.len());
    path.split_at_checked(end).unwrap_or((path, ""))
}

/// Returns whether a text can be the name of a protocol. A path with a `:` in it is none if a
/// `/` comes before.
fn is_protocol(text: &str) -> bool {
    text.starts_with(|first: char| first.is_ascii_alphabetic())
        && text
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'+' | b'-' | b'.'))
}

/// Checks that this is `http`.
fn check_protocol(name: &str) -> Result<(), Wrong> {
    if name.eq_ignore_ascii_case("http") {
        Ok(())
    } else if name.eq_ignore_ascii_case("https") {
        Err(Wrong::Encrypted)
    } else {
        Err(Wrong::OtherProtocol)
    }
}

/// Reads a port, which has only digits.
fn read_port(text: &str) -> Option<NonZeroU16> {
    let has_only_digits = text.bytes().all(|byte| byte.is_ascii_digit());
    text.parse().ok().filter(|_| has_only_digits)
}

/// Writes spaces and everything outside of ASCII as `%` with a number, as a request needs it.
fn encoded(path: &str) -> Result<String, Wrong> {
    if path.contains(char::is_control) {
        return Err(Wrong::Invalid);
    }
    let mut encoded = String::with_capacity(path.len());
    for byte in path.bytes() {
        if byte.is_ascii_graphic() {
            encoded.push(byte.into());
        } else {
            encoded.push_str(&format!("%{byte:02X}"));
        }
    }
    Ok(encoded)
}

/// Follows the parts `.` and `..` of a path that begins with `/`.
fn without_dots(path: &str) -> String {
    let mut parts: Vec<&str> = Vec::new();
    let mut rest = path.split('/').skip(1).peekable();
    while let Some(part) = rest.next() {
        let is_last = rest.peek().is_none();
        match part {
            "." => {}
            ".." => drop(parts.pop()),
            part => {
                parts.push(part);
                continue;
            }
        }
        // The path still leads to a folder.
        if is_last {
            parts.push("");
        }
    }
    format!("/{}", parts.join("/"))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Writes an address with all its parts.
    fn whole(address: Result<Address, Wrong>) -> Result<String, Wrong> {
        address.map(|address| format!("{} {} {}", address.host, address.port, address.path))
    }

    #[test]
    fn addresses_are_read() {
        for (text, expected) in [
            ("http://example.org/a.txt", "example.org 80 /a.txt"),
            ("HTTP://example.org", "example.org 80 /"),
            ("example.org", "example.org 80 /"),
            ("10.0.2.2:8080/a", "10.0.2.2 8080 /a"),
            ("a:65535?b=c/d", "a 65535 /?b=c/d"),
            ("a/b?u=http://c/d#e", "a 80 /b?u=http://c/d"),
            ("a/b#c?d/e", "a 80 /b"),
            ("a#b", "a 80 /"),
            ("a/b c/ü%20", "a 80 /b%20c/%C3%BC%20"),
            ("a//b/../c", "a 80 //b/../c"),
        ] {
            assert_eq!(whole(Address::read(text)).as_deref(), Ok(expected));
        }
    }

    #[test]
    fn wrong_addresses_are_refused() {
        for (text, wrong) in [
            ("https://example.org", Wrong::Encrypted),
            ("HttpS://", Wrong::Encrypted),
            ("ftp://example.org", Wrong::OtherProtocol),
            ("://example.org", Wrong::OtherProtocol),
            ("", Wrong::Invalid),
            ("http://", Wrong::Invalid),
            ("http:///a", Wrong::Invalid),
            ("/a", Wrong::Invalid),
            ("a:/b", Wrong::Invalid),
            ("a:0", Wrong::Invalid),
            ("a:+80", Wrong::Invalid),
            ("a:65536", Wrong::Invalid),
            ("a:80:80", Wrong::Invalid),
            ("me@a", Wrong::Invalid),
            ("me:secret@a", Wrong::Invalid),
            ("[::1]/a", Wrong::Invalid),
            ("a b/c", Wrong::Invalid),
            ("a..b", Wrong::Invalid),
            ("a/b\r\nc", Wrong::Invalid),
            ("a/\u{85}", Wrong::Invalid),
        ] {
            assert_eq!(whole(Address::read(text)), Err(wrong), "{text}");
        }
    }

    #[test]
    fn links_are_followed() {
        let page = Address::read("a.org:81/b/c/d?e/f").unwrap();
        for (link, expected) in [
            ("http://x.org/y", "x.org 80 /y"),
            ("Http://x.org:5", "x.org 5 /"),
            ("//x.org/y", "x.org 80 /y"),
            ("/y", "a.org 81 /y"),
            ("/y/../z/./", "a.org 81 /z/"),
            ("y", "a.org 81 /b/c/y"),
            ("../y?z", "a.org 81 /b/y?z"),
            ("../../../../y", "a.org 81 /y"),
            ("..", "a.org 81 /b/"),
            (".", "a.org 81 /b/c/"),
            ("?z", "a.org 81 /b/c/d?z"),
            ("", "a.org 81 /b/c/d?e/f"),
            ("#g", "a.org 81 /b/c/d?e/f"),
            ("./y:z", "a.org 81 /b/c/y:z"),
            ("y?a=../b", "a.org 81 /b/c/y?a=../b"),
        ] {
            assert_eq!(whole(page.follow(link)).as_deref(), Ok(expected), "{link}");
        }
        for (link, wrong) in [
            ("https://a.org/", Wrong::Encrypted),
            ("https:", Wrong::Encrypted),
            ("mailto:a", Wrong::OtherProtocol),
            ("http:/y", Wrong::Invalid),
            ("//", Wrong::Invalid),
            ("/\u{1b}[2J", Wrong::Invalid),
        ] {
            assert_eq!(whole(page.follow(link)), Err(wrong), "{link}");
        }
    }

    #[test]
    fn a_request_names_only_an_unusual_port() {
        for (text, expected) in [("a.org:80", "a.org"), ("a.org:81", "a.org:81")] {
            assert_eq!(Address::read(text).unwrap().computer(), expected);
        }
    }
}
