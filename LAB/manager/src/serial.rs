//! Instruments on a serial (RS-232) line behind a USB (Universal Serial Bus) adapter, the 34401A's way: 9600 baud, the
//! meter taken to remote for each question and given back to its front panel after it.

use std::fs::{File, OpenOptions};
use std::io::{Read, Write};
use std::process::Command;
use std::sync::Mutex;
use std::thread;
use std::time::{Duration, Instant};

/// The line as a 34401A leaves the factory: seven bits, even parity, two stop bits, XON/XOFF flow. No ladder of other
/// settings: a wrong one is a command error to the meter, and it beeps. `-hupcl`: closing does not drop DTR.
const LINE: [&str; 7] = ["cs7", "parenb", "-parodd", "cstopb", "ixon", "ixoff", "-hupcl"];

/// One conversation at a time on the serial lines.
static TURN: Mutex<()> = Mutex::new(());

/// The serial ports of this computer, by their lasting names: (path, the number of the port behind it).
pub fn ports() -> Vec<(String, u16)> {
    let listed = std::fs::read_dir("/dev/serial/by-id").map(|listed| listed.flatten().map(|entry| entry.path()).collect::<Vec<_>>());
    let mut found: Vec<(String, u16)> = listed
        .unwrap_or_default()
        .iter()
        .filter_map(|path| {
            let target = std::fs::canonicalize(path).ok()?.to_string_lossy().into_owned();
            let digits: String = target.chars().rev().take_while(char::is_ascii_digit).collect::<Vec<_>>().into_iter().rev().collect();
            Some((path.to_string_lossy().into_owned(), digits.parse().ok()?))
        })
        .collect();
    found.sort_by_key(|(_, number)| *number);
    found
}

/// Sets the line, a read giving up after half a second of silence.
fn set_line(path: &str) -> Result<File, String> {
    let set = Command::new("stty").args(["-F", path, "9600", "raw", "-echo", "clocal", "cread", "min", "0", "time", "5"]).args(LINE).status();
    if !set.is_ok_and(|status| status.success()) {
        return Err("the serial port cannot be set: is it in use, and are you in the group dialout?".to_owned());
    }
    OpenOptions::new().read(true).write(true).open(path).map_err(|error| error.to_string())
}

/// Reads one line, waiting `milliseconds` for it.
fn read_line(line: &mut File, milliseconds: u64) -> String {
    let (mut answer, mut piece, last) = (Vec::new(), [0u8; 256], Instant::now() + Duration::from_millis(milliseconds));
    while !answer.ends_with(b"\n") && Instant::now() < last && answer.len() < 65536 {
        match line.read(&mut piece) {
            Ok(count) => answer.extend_from_slice(&piece[..count]),
            // another reader on the port took the bytes, or none are there yet
            Err(_) => thread::sleep(Duration::from_millis(50)),
        }
    }
    String::from_utf8_lossy(&answer).trim().to_owned()
}

/// Asks `command` of the meter on `path`.
pub fn ask(path: &str, command: &str, milliseconds: u64) -> Result<String, String> {
    let _turn = TURN.lock().map_err(|_| "the serial lines are not free")?;
    let mut line = set_line(path)?;
    let mut say = |line: &mut File, words: &str| line.write_all(format!("{words}\n").as_bytes()).map_err(|error| error.to_string());
    say(&mut line, "SYST:REM")?;
    thread::sleep(Duration::from_millis(300));
    say(&mut line, command)?;
    let answer = read_line(&mut line, milliseconds);
    say(&mut line, "SYST:LOC")?;
    thread::sleep(Duration::from_millis(200));
    if answer.is_empty() { Err("no answer".to_owned()) } else { Ok(answer) }
}

/// The name the person gave the adapter of `path`: `alias` of the section of `aliases.ini` (in the host's settings
/// folder, the format of APK.plugin.protocol.SERIAL_COM) whose title ends with the adapter's serial number.
pub fn alias(path: &str) -> String {
    let home = std::env::var("HOME").unwrap_or_default();
    let text = std::fs::read_to_string(format!("{home}/.config/test-equipment-host/aliases.ini")).unwrap_or_default();
    alias_in(&text, path)
}

fn alias_in(text: &str, path: &str) -> String {
    let mut ours = false;
    for line in text.lines().map(str::trim) {
        if let Some(title) = line.strip_prefix("[port:").and_then(|title| title.strip_suffix(']')) {
            let serial = title.rsplit(':').next().unwrap_or_default();
            ours = !serial.is_empty() && path.contains(&format!("_{serial}-"));
        } else if let Some((key, value)) = line.split_once('=') {
            if ours && key.trim() == "alias" {
                return value.trim().to_owned();
            }
        }
    }
    String::new()
}

#[cfg(test)]
mod tests {
    #[test]
    fn finds_the_adapter_by_its_serial_number() {
        let aliases = "[port:usb:067b:23a3:ABC1]\nalias = TOP RIGHT\n[port:byid:other]\nalias = OTHER\n";
        assert_eq!(super::alias_in(aliases, "/dev/serial/by-id/usb-Prolific_ABC1-if00-port0"), "TOP RIGHT");
        assert_eq!(super::alias_in(aliases, "/dev/serial/by-id/usb-Prolific_XYZ-if00-port0"), "");
    }
}
