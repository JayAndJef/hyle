//! Presses keys on a virtual computer and takes pictures of its screen, through QEMU's control
//! socket. Its language is JSON, one object in a line, and our needs are so small that no
//! library is worth it.

use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::thread;
use std::time::{Duration, Instant};

use crate::Result;

/// How long QEMU has to open the socket, and to answer.
const LIMIT: Duration = Duration::from_secs(20);

/// The time between two keys. The keyboard's chip in QEMU keeps only 16 bytes, and drops more.
const PAUSE: Duration = Duration::from_millis(8);

/// The same for a keyboard on USB. It reports every 10 ms at most, and one key at a time.
pub const USB_PAUSE: Duration = Duration::from_millis(14);

/// The connection to one virtual computer.
pub struct Control {
    /// Where commands go.
    commands: UnixStream,
    /// Where answers and events come from.
    answers: BufReader<UnixStream>,
    /// The time between two keys.
    pub pause: Duration,
}

impl Control {
    /// Connects to a QEMU that was started a moment ago.
    ///
    /// # Errors
    /// Fails if it does not open the socket in time.
    pub fn connect(socket: &Path) -> Result<Self> {
        let start = Instant::now();
        let commands = loop {
            match UnixStream::connect(socket) {
                Ok(stream) => break stream,
                Err(_) if start.elapsed() < LIMIT => thread::sleep(Duration::from_millis(20)),
                Err(e) => return Err(format!("QEMU does not listen: {e}")),
            }
        };
        let fail = |e| format!("no connection to QEMU: {e}");
        commands.set_read_timeout(Some(LIMIT)).map_err(fail)?;
        let answers = BufReader::new(commands.try_clone().map_err(fail)?);
        let mut control = Self {
            commands,
            answers,
            pause: PAUSE,
        };
        control.execute(r#"{"execute":"qmp_capabilities"}"#)?;
        Ok(control)
    }

    /// Sends a command, waits until QEMU has carried it out, and returns the line with its answer.
    fn execute(&mut self, command: &str) -> Result<String> {
        let fail = |e| format!("no connection to QEMU: {e}");
        writeln!(self.commands, "{command}").map_err(fail)?;
        loop {
            let mut line = String::new();
            if self.answers.read_line(&mut line).map_err(fail)? == 0 {
                return Err("QEMU has ended".to_owned());
            }
            // Everything else is a greeting or an event.
            if line.starts_with(r#"{"return""#) {
                return Ok(line);
            }
            if line.starts_with(r#"{"error""#) {
                return Err(format!("QEMU refuses {command}: {}", line.trim_end()));
            }
        }
    }

    /// Presses keys together, such as `["alt", "2"]`, and lets them go in the other order. The
    /// names are those of QEMU's type `QKeyCode`.
    ///
    /// # Errors
    /// Fails if QEMU does not know a key, or has ended.
    pub fn press(&mut self, keys: &[&str]) -> Result {
        let down = keys.iter().map(|key| (key, true));
        let up = keys.iter().rev().map(|key| (key, false));
        for (key, is_down) in down.chain(up) {
            self.send_key(key, is_down)?;
            thread::sleep(self.pause);
        }
        Ok(())
    }

    /// Taps one key without any pause, for somebody who takes the time.
    ///
    /// # Errors
    /// As for [`Control::press`].
    pub fn tap(&mut self, key: &str) -> Result {
        self.send_key(key, true)?;
        self.send_key(key, false)
    }

    /// Types text on a US keyboard.
    ///
    /// # Errors
    /// As for [`Control::press`]. Fails too if no key has the character.
    pub fn type_text(&mut self, text: &str) -> Result {
        for character in text.chars() {
            let (key, has_shift) =
                key(character).ok_or_else(|| format!("no key for {character:?}"))?;
            if has_shift {
                self.press(&["shift", &key])?;
            } else {
                self.press(&[&key])?;
            }
        }
        Ok(())
    }

    /// Holds a key down for this time.
    ///
    /// # Errors
    /// As for [`Control::press`].
    pub fn hold(&mut self, key: &str, time: Duration) -> Result {
        self.send_key(key, true)?;
        thread::sleep(time);
        self.send_key(key, false)
    }

    /// Presses a key, or lets it go.
    ///
    /// # Errors
    /// As for [`Control::press`].
    pub fn send_key(&mut self, key: &str, is_down: bool) -> Result {
        self.execute(&format!(
            r#"{{"execute":"input-send-event","arguments":{{"events":[{{"type":"key","data":{{"down":{is_down},"key":{{"type":"qcode","data":"{key}"}}}}}}]}}}}"#
        ))
        .map(drop)
    }

    /// Plugs in a USB device. `port` is a path such as `2.1`, for port 1 of the hub at port 2.
    ///
    /// # Errors
    /// Fails if QEMU does not know the device or the port.
    pub fn plug(&mut self, device: &str, name: &str, controller: &str, port: &str) -> Result {
        self.execute(&format!(
            r#"{{"execute":"device_add","arguments":{{"driver":"{device}","id":"{name}","bus":"{controller}.0","port":"{port}"}}}}"#
        ))
        .map(drop)
    }

    /// Plugs in a stick whose contents are at QEMU's node `node`, with sectors of this size.
    ///
    /// # Errors
    /// Fails if QEMU does not know the node or the port.
    pub fn plug_stick(&mut self, node: &str, controller: &str, port: &str, sector: u64) -> Result {
        self.execute(&format!(
            r#"{{"execute":"device_add","arguments":{{"driver":"usb-storage","id":"{node}-stick","bus":"{controller}.0","port":"{port}","drive":"{node}","logical_block_size":{sector},"physical_block_size":{sector}}}}}"#
        ))
        .map(drop)
    }

    /// Pulls out the device with this name.
    ///
    /// # Errors
    /// Fails if there is none.
    pub fn pull_out(&mut self, name: &str) -> Result {
        self.execute(&format!(
            r#"{{"execute":"device_del","arguments":{{"id":"{name}"}}}}"#
        ))
        .map(drop)
    }

    /// Saves a picture of the screen in the format PPM.
    ///
    /// # Errors
    /// Fails if QEMU cannot write the file.
    pub fn take_picture(&mut self, file: &Path) -> Result {
        self.execute(&format!(
            r#"{{"execute":"screendump","arguments":{{"filename":"{}"}}}}"#,
            file.display()
        ))
        .map(drop)
    }

    /// Returns whether the computer stands still after it was to be switched off.
    ///
    /// # Errors
    /// Fails if QEMU has ended.
    pub fn has_stopped(&mut self) -> Result<bool> {
        let answer = self.execute(r#"{"execute":"query-status"}"#)?;
        Ok(answer.contains(r#""status": "shutdown""#))
    }

    /// Runs a command of QEMU's monitor for people, and returns the line with its answer. The
    /// ends of lines in it are written as in JSON. The command must have no `"` and no `\`.
    ///
    /// # Errors
    /// Fails if QEMU has ended. A mistake in the command is only in the answer.
    pub fn monitor(&mut self, command: &str) -> Result<String> {
        self.execute(&format!(
            r#"{{"execute":"human-monitor-command","arguments":{{"command-line":"{command}"}}}}"#
        ))
    }
}

/// Returns QEMU's name for the key with this character, and whether it needs Shift.
fn key(character: char) -> Option<(String, bool)> {
    let named = |name: &str, has_shift| Some((name.to_owned(), has_shift));
    if character.is_ascii_lowercase() || character.is_ascii_digit() {
        return named(&character.to_string(), false);
    }
    if character.is_ascii_uppercase() {
        return named(&character.to_ascii_lowercase().to_string(), true);
    }
    if let Some(digit) = ")!@#$%^&*(".find(character) {
        return named(&digit.to_string(), true);
    }
    let keys = [
        (' ', ' ', "spc"),
        ('\n', '\n', "ret"),
        ('\t', '\t', "tab"),
        ('-', '_', "minus"),
        ('=', '+', "equal"),
        ('[', '{', "bracket_left"),
        (']', '}', "bracket_right"),
        (';', ':', "semicolon"),
        ('\'', '"', "apostrophe"),
        ('`', '~', "grave_accent"),
        ('\\', '|', "backslash"),
        (',', '<', "comma"),
        ('.', '>', "dot"),
        ('/', '?', "slash"),
    ];
    let (plain, _, name) = keys
        .into_iter()
        .find(|(plain, shifted, _)| [*plain, *shifted].contains(&character))?;
    named(name, plain != character)
}

#[cfg(test)]
mod tests {
    use super::key;

    #[test]
    fn every_character_of_ascii_has_a_key_of_its_own() {
        let mut keys: Vec<_> = (' '..='~')
            .map(|character| key(character).unwrap())
            .collect();
        keys.sort_unstable();
        keys.dedup();
        assert_eq!(keys.len(), 95);
        assert_eq!(key('$'), Some(("4".to_owned(), true)));
        assert_eq!(key('é'), None);
    }
}
