//! Instruments on a serial (RS-232) line behind a USB (Universal Serial Bus) adapter, the 34401A's way: 9600 baud, the
//! meter taken to remote for each question and given back to its front panel after it.

use std::fs::{File, OpenOptions};
use std::io::{Read, Write};
use std::process::Command;
use std::sync::Mutex;
use std::thread;
use std::time::{Duration, Instant};

/// The frames tried, as `stty` words: seven bits with even parity (the factory setting), then eight with none.
pub const FRAMES: [(&str, [&str; 4]); 2] = [("7E2", ["cs7", "parenb", "-parodd", "cstopb"]), ("8N2", ["cs8", "-parenb", "-parodd", "cstopb"])];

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
fn set_line(path: &str, frame: &str) -> Result<File, String> {
    let words = FRAMES.iter().find(|(name, _)| *name == frame).ok_or("no such frame")?.1;
    let set = Command::new("stty").args(["-F", path, "9600", "raw", "-echo", "clocal", "cread", "min", "0", "time", "5"]).args(words).status();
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
pub fn ask(path: &str, frame: &str, command: &str, milliseconds: u64) -> Result<String, String> {
    let _turn = TURN.lock().map_err(|_| "the serial lines are not free")?;
    let mut line = set_line(path, frame)?;
    let mut say = |line: &mut File, words: &str| line.write_all(format!("{words}\n").as_bytes()).map_err(|error| error.to_string());
    say(&mut line, "SYST:REM")?;
    thread::sleep(Duration::from_millis(300));
    say(&mut line, command)?;
    let answer = read_line(&mut line, milliseconds);
    say(&mut line, "SYST:LOC")?;
    thread::sleep(Duration::from_millis(200));
    if answer.is_empty() { Err("no answer".to_owned()) } else { Ok(answer) }
}
