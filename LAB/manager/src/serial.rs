//! Instruments on a serial (RS-232) line behind a USB (Universal Serial Bus) adapter, the 34401A's way: the meter taken
//! to remote for each question and given back to its front panel after it. A port's line settings and the person's name
//! for it are read from `aliases.ini`, the format of APK.plugin.protocol.SERIAL_COM.

use std::collections::BTreeMap;
use std::fs::{File, OpenOptions};
use std::io::{Read, Write};
use std::path::PathBuf;
use std::process::Command;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

/// The speeds a port may be set to.
const SPEEDS: [&str; 8] = ["1200", "2400", "4800", "9600", "19200", "38400", "57600", "115200"];
/// The longest name a port may be given, in characters.
const LONGEST_NAME: usize = 40;

/// How one port is set.
#[derive(Debug, PartialEq)]
struct Line {
    baud: String,
    data_bits: String,
    parity: String,
    stop_bits: String,
    flow_control: String,
}

impl Line {
    /// The line as a 34401A leaves the factory: seven bits, even parity, two stop bits, XON/XOFF flow.
    fn factory() -> Line {
        let [baud, data_bits, parity, stop_bits, flow_control] = ["9600", "7", "E", "2", "XON/XOFF"].map(str::to_owned);
        Line { baud, data_bits, parity, stop_bits, flow_control }
    }

    /// The words `stty` takes for this line. `-hupcl`: closing does not drop DTR (Data Terminal Ready).
    fn words(&self) -> Result<Vec<String>, String> {
        let unknown = |name: &str, value: &str| format!("aliases.ini: {name} = {value} is not known");
        if !SPEEDS.contains(&self.baud.as_str()) {
            return Err(unknown("baud", &self.baud));
        }
        if !["5", "6", "7", "8"].contains(&self.data_bits.as_str()) {
            return Err(unknown("data_bits", &self.data_bits));
        }
        let parity: &[&str] = match self.parity.to_ascii_uppercase().as_str() {
            "E" => &["parenb", "-parodd"],
            "O" => &["parenb", "parodd"],
            "N" | "NONE" => &["-parenb"],
            _ => return Err(unknown("parity", &self.parity)),
        };
        let stop_bits = match self.stop_bits.as_str() {
            "1" => "-cstopb",
            "2" => "cstopb",
            _ => return Err(unknown("stop_bits", &self.stop_bits)),
        };
        let flow: &[&str] = match self.flow_control.to_ascii_uppercase().as_str() {
            "XON/XOFF" => &["ixon", "ixoff", "-crtscts"],
            "RTS/CTS" => &["-ixon", "-ixoff", "crtscts"],
            "NONE" => &["-ixon", "-ixoff", "-crtscts"],
            _ => return Err(unknown("flow_control", &self.flow_control)),
        };
        let mut words = vec![self.baud.clone(), "raw".to_owned(), format!("cs{}", self.data_bits), stop_bits.to_owned(), "-hupcl".to_owned()];
        words.extend(parity.iter().chain(flow).map(|word| (*word).to_owned()));
        Ok(words)
    }
}

/// Each line asked before, still open, by its path, with one conversation at a time on each: a slow meter keeps no other
/// waiting. Why still open: after a port was closed for two or three seconds, a 34401A did not answer about one first
/// question in four, and put `-410,"Query INTERRUPTED"` in its error queue; with the port held open it answered each one
/// (measured on three meters on 2027-01-02).
static LINES: Mutex<BTreeMap<String, Arc<Mutex<Option<File>>>>> = Mutex::new(BTreeMap::new());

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

/// `O_NOCTTY` of the system's `fcntl.h`: the port does not become the terminal of this process. Why: a service has no
/// terminal, so the first port it opened became one, and the system ended the host (the hang-up signal) when that
/// adapter was pulled out.
#[cfg(target_os = "linux")]
const NOT_OUR_TERMINAL: i32 = 0o400;
#[cfg(not(target_os = "linux"))]
const NOT_OUR_TERMINAL: i32 = 0x2_0000;

/// Sets the port as `line_of` says (no ladder of settings is tried: a wrong one is a command error to the meter, and it
/// beeps), a read giving up after half a second of silence.
fn set_line(path: &str) -> Result<File, String> {
    let words = line_of(&aliases(), path).words()?;
    let set = Command::new("stty").args(["-F", path]).args(words).args(["-echo", "clocal", "cread", "min", "0", "time", "5"]).status();
    if !set.is_ok_and(|status| status.success()) {
        return Err("the serial port cannot be set: is it in use, and are you in the group dialout?".to_owned());
    }
    use std::os::unix::fs::OpenOptionsExt;
    OpenOptions::new().read(true).write(true).custom_flags(NOT_OUR_TERMINAL).open(path).map_err(|error| error.to_string())
}

/// Reads one line, waiting `milliseconds` for it; empty if its end did not come. Why not the part that came: a 34401A on
/// 100 power line cycles sends one character, then measures for three seconds before it sends the rest.
fn read_line(line: &mut impl Read, milliseconds: u64) -> String {
    let (mut answer, mut piece, last) = (Vec::new(), [0u8; 256], Instant::now() + Duration::from_millis(milliseconds));
    while !answer.ends_with(b"\n") && Instant::now() < last && answer.len() < 65536 {
        match line.read(&mut piece) {
            Ok(count) if count > 0 => answer.extend_from_slice(&piece[..count]),
            // another reader on the port took the bytes, or none are there yet
            _ => thread::sleep(Duration::from_millis(50)),
        }
    }
    if !answer.ends_with(b"\n") {
        return String::new();
    }
    String::from_utf8_lossy(&answer).trim().to_owned()
}

/// Asks `command` of the meter on `path`.
pub fn ask(path: &str, command: &str, milliseconds: u64) -> Result<String, String> {
    let place = LINES.lock().map_err(|_| "the serial lines are not free")?.entry(path.to_owned()).or_default().clone();
    let mut place = place.lock().map_err(|_| "the serial line is not free")?;
    let line = hold(&mut place, set_line(path))?;
    let answer = converse(line, command, milliseconds);
    if answer.is_err() {
        // closed, so that what still comes of this answer is not taken for the next one
        *place = None;
    }
    answer
}

/// Keeps the line just opened in place of the one held there, which closes only now, so that the port is never closed
/// between two questions. A port that cannot be opened (its adapter was pulled out) is held no more.
fn hold<Held>(place: &mut Option<Held>, opened: Result<Held, String>) -> Result<&mut Held, String> {
    // `opened` is open already, so the earlier one may close here
    *place = None;
    Ok(place.insert(opened?))
}

/// Ends the measurement a 34401A is in (its manual's "device clear" over a serial line), and its settings stay. Why: on
/// 100 power line cycles a reading takes over three seconds, the next one starts by itself, and the meter answered none of
/// four questions; with this before the question it answered eleven of eleven (measured on 2027-01-02).
const END_MEASUREMENT: &[u8] = b"\x03";
/// The wait after `SYST:REM`, in milliseconds. Why: the meter must have taken it before its measurement is ended. With 100
/// it lost the remote state, and refused each `READ?` with `+550,"Command not allowed in local"` and a beep.
const REMOTE_MILLISECONDS: u64 = 400;
/// A meter that answers a small question later than this is in a long measurement.
const QUICK_MILLISECONDS: u128 = 1000;

/// Tells if `command` starts a measurement, which a 34401A does only in remote.
fn measures(command: &str) -> bool {
    command.split(';').any(|part| ["READ", "MEAS", "INIT"].iter().any(|word| part.trim_start_matches([' ', ':']).to_ascii_uppercase().starts_with(word)))
}

fn say(line: &mut impl Write, words: &str) -> Result<(), String> {
    line.write_all(format!("{words}\n").as_bytes()).map_err(|error| error.to_string())
}

/// Takes a meter that may be in a long measurement to remote, and stays there until the measurement is over. Why: such a
/// meter takes `SYST:REM` only between two readings, and a `READ?` before that is lost or refused. A quick meter loses only
/// the time of one small question.
fn stay_remote(line: &mut (impl Read + Write), milliseconds: u64) -> Result<(), String> {
    let asked = Instant::now();
    say(line, "*OPC?")?;
    read_line(line, milliseconds);
    let taken = asked.elapsed();
    if taken.as_millis() > QUICK_MILLISECONDS {
        say(line, "SYST:REM")?;
        thread::sleep(taken + Duration::from_millis(500));
    }
    Ok(())
}

/// One question over an open line: the meter to remote, its measurement ended, the question, its answer, the meter back to
/// its front panel.
fn converse(line: &mut (impl Read + Write), command: &str, milliseconds: u64) -> Result<String, String> {
    say(line, "SYST:REM")?;
    thread::sleep(Duration::from_millis(REMOTE_MILLISECONDS));
    line.write_all(END_MEASUREMENT).map_err(|error| error.to_string())?;
    thread::sleep(Duration::from_millis(300));
    if measures(command) {
        stay_remote(line, milliseconds)?;
    }
    say(line, command)?;
    let answer = read_line(line, milliseconds);
    say(line, "SYST:LOC")?;
    thread::sleep(Duration::from_millis(200));
    if answer.is_empty() { Err("no answer".to_owned()) } else { Ok(answer) }
}

fn aliases_file() -> PathBuf {
    PathBuf::from(std::env::var("HOME").unwrap_or_default()).join(".config/test-equipment-host/aliases.ini")
}

fn aliases() -> String {
    std::fs::read_to_string(aliases_file()).unwrap_or_default()
}

/// Tells if the section titled `title` is the one of the port at `path`: its title is `port:byid:<the port's lasting
/// name>`, or ends with the adapter's serial number.
fn is_section_of(title: &str, path: &str) -> bool {
    let Some(identity) = title.strip_prefix("port:") else { return false };
    if let Some(name) = identity.strip_prefix("byid:") {
        return path.rsplit('/').next() == Some(name);
    }
    let serial = identity.rsplit(':').next().unwrap_or_default();
    !serial.is_empty() && path.contains(&format!("_{serial}-"))
}

/// The title of a section, if `line` starts one.
fn title_of(line: &str) -> Option<&str> {
    line.trim().strip_prefix('[')?.strip_suffix(']')
}

/// The value of `key` in the section of the port at `path`.
fn value_of(text: &str, path: &str, key: &str) -> Option<String> {
    let mut ours = false;
    for line in text.lines().map(str::trim) {
        if let Some(title) = title_of(line) {
            ours = is_section_of(title, path);
        } else if let Some((name, value)) = line.split_once('=') {
            if ours && name.trim() == key {
                return Some(value.trim().to_owned()).filter(|value| !value.is_empty());
            }
        }
    }
    None
}

/// The line settings of the port at `path`: each one its section names, else the factory's.
fn line_of(text: &str, path: &str) -> Line {
    let factory = Line::factory();
    let value = |key: &str, standing: String| value_of(text, path, key).unwrap_or(standing);
    Line {
        baud: value("baud", factory.baud),
        data_bits: value("data_bits", factory.data_bits),
        parity: value("parity", factory.parity),
        stop_bits: value("stop_bits", factory.stop_bits),
        flow_control: value("flow_control", factory.flow_control),
    }
}

/// The name the person gave the adapter of `path`: `alias` of its section of `aliases.ini`, in the host's settings folder.
pub fn alias(path: &str) -> String {
    value_of(&aliases(), path, "alias").unwrap_or_default()
}

/// The text of `aliases.ini` with the port at `path` named `name`, every other line kept.
fn renamed(text: &str, path: &str, name: &str) -> String {
    let mut lines: Vec<String> = text.lines().map(str::to_owned).collect();
    let start = lines.iter().position(|line| title_of(line).is_some_and(|title| is_section_of(title, path)));
    let written = format!("alias = {name}");
    match start {
        Some(start) => {
            let end = lines.iter().skip(start + 1).position(|line| title_of(line).is_some()).map_or(lines.len(), |length| start + 1 + length);
            let named = (start + 1..end).find(|index| lines[*index].split_once('=').is_some_and(|(key, _)| key.trim() == "alias"));
            match named {
                Some(index) => lines[index] = written,
                None => lines.insert(start + 1, written),
            }
        }
        None => lines.extend([String::new(), format!("[port:byid:{}]", path.rsplit('/').next().unwrap_or_default()), written]),
    }
    lines.join("\n") + "\n"
}

/// Names the adapter of `path`; an empty name takes the name away. Gives the name as written.
pub fn set_alias(path: &str, name: &str) -> Result<String, String> {
    let name = name.trim();
    if name.chars().count() > LONGEST_NAME || name.chars().any(char::is_control) {
        return Err(format!("a name has at most {LONGEST_NAME} characters, on one line"));
    }
    static WRITING: Mutex<()> = Mutex::new(());
    let _writing = WRITING.lock().map_err(|_| "the names are not free")?;
    let file = aliases_file();
    // a file that is there and cannot be read is not written over
    let text = match std::fs::read_to_string(&file) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(error) => return Err(error.to_string()),
    };
    let folder = file.parent().ok_or("no settings folder")?;
    std::fs::create_dir_all(folder).map_err(|error| error.to_string())?;
    let fresh = file.with_extension("ini.new");
    std::fs::write(&fresh, renamed(&text, path, name)).and_then(|()| std::fs::rename(&fresh, &file)).map_err(|error| error.to_string())?;
    Ok(name.to_owned())
}

#[cfg(test)]
mod tests {
    use std::io::{Read, Write};

    const PATH: &str = "/dev/serial/by-id/usb-Prolific_ABC1-if00-port0";

    #[test]
    fn finds_the_adapter_by_its_serial_number() {
        let aliases = "[port:usb:067b:23a3:ABC1]\nalias = TOP RIGHT\n[port:byid:other]\nalias = OTHER\n";
        assert_eq!(super::value_of(aliases, PATH, "alias").as_deref(), Some("TOP RIGHT"));
        assert_eq!(super::value_of(aliases, "/dev/serial/by-id/usb-Prolific_XYZ-if00-port0", "alias"), None);
        assert_eq!(super::value_of(aliases, "/dev/serial/by-id/other", "alias").as_deref(), Some("OTHER"));
    }

    #[test]
    fn a_port_with_no_settings_is_the_factory_meter() {
        let words = super::line_of("", PATH).words().expect("words");
        assert_eq!(words, ["9600", "raw", "cs7", "cstopb", "-hupcl", "parenb", "-parodd", "ixon", "ixoff", "-crtscts"]);
    }

    #[test]
    fn a_port_is_set_as_its_section_says() {
        let aliases = "[port:usb:067b:23a3:ABC1]\nbaud = 19200\ndata_bits = 8\nparity = N\nstop_bits = 1\nflow_control = RTS/CTS\n";
        let words = super::line_of(aliases, PATH).words().expect("words");
        assert_eq!(words, ["19200", "raw", "cs8", "-cstopb", "-hupcl", "-parenb", "-ixon", "-ixoff", "crtscts"]);
        for wrong in ["baud = 1234", "data_bits = 9", "parity = M", "stop_bits = 3", "flow_control = DSR", "baud = 9600 ; reboot"] {
            assert!(super::line_of(&format!("[port:usb:1:2:ABC1]\n{wrong}\n"), PATH).words().is_err(), "{wrong}");
        }
    }

    #[test]
    fn a_name_is_written_and_every_other_line_is_kept() {
        let aliases = "# names\n[port:usb:067b:23a3:ABC1]\nalias = OLD\nbaud = 9600\n\n[port:byid:other]\nalias = OTHER\n";
        assert_eq!(super::renamed(aliases, PATH, "NEW"), aliases.replace("OLD", "NEW"));
        assert_eq!(super::renamed("[port:usb:1:2:ABC1]\nbaud = 9600\n", PATH, "NEW"), "[port:usb:1:2:ABC1]\nalias = NEW\nbaud = 9600\n");
        let added = super::renamed("", "/dev/serial/by-id/usb-1a86_USB_Serial-if00-port0", "BENCH");
        assert_eq!(super::value_of(&added, "/dev/serial/by-id/usb-1a86_USB_Serial-if00-port0", "alias").as_deref(), Some("BENCH"));
    }

    #[test]
    fn a_line_is_held_until_the_next_one_is_open_and_let_go_when_its_port_is_gone() {
        let mut place = None;
        let (first, second) = (std::sync::Arc::new(1), std::sync::Arc::new(2));
        super::hold(&mut place, Ok(first.clone())).expect("held");
        assert_eq!(std::sync::Arc::strong_count(&first), 2);
        assert_eq!(super::hold(&mut place, Ok(second.clone())).map(|line| **line), Ok(2));
        assert_eq!((std::sync::Arc::strong_count(&first), std::sync::Arc::strong_count(&second)), (1, 2));
        assert_eq!(super::hold(&mut place, Err("pulled out".to_owned())), Err("pulled out".to_owned()));
        assert!(place.is_none());
    }

    /// A meter that answers once it has been asked.
    #[derive(Default)]
    struct Meter {
        heard: Vec<u8>,
        answered: bool,
    }

    impl Read for Meter {
        fn read(&mut self, piece: &mut [u8]) -> std::io::Result<usize> {
            if self.answered || !self.heard.ends_with(b"*IDN?\n") {
                return Ok(0);
            }
            self.answered = true;
            let answer = b"HEWLETT-PACKARD,34401A,0,11-5-2\r\n";
            piece[..answer.len()].copy_from_slice(answer);
            Ok(answer.len())
        }
    }

    impl Write for Meter {
        fn write(&mut self, piece: &[u8]) -> std::io::Result<usize> {
            self.heard.extend_from_slice(piece);
            Ok(piece.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    #[test]
    fn the_meter_is_taken_to_remote_and_given_back() {
        let mut meter = Meter::default();
        assert_eq!(super::converse(&mut meter, "*IDN?", 500).as_deref(), Ok("HEWLETT-PACKARD,34401A,0,11-5-2"));
        assert_eq!(meter.heard, b"SYST:REM\n\x03*IDN?\nSYST:LOC\n");
        assert_eq!(super::converse(&mut Meter::default(), "VOLT?", 100), Err("no answer".to_owned()));
    }

    /// A meter in a long measurement: its first answer comes late.
    #[derive(Default)]
    struct SlowMeter {
        heard: Vec<u8>,
        answers: usize,
    }

    impl Read for SlowMeter {
        fn read(&mut self, piece: &mut [u8]) -> std::io::Result<usize> {
            if self.answers == 0 {
                std::thread::sleep(std::time::Duration::from_millis(1100));
            }
            self.answers += 1;
            piece[..2].copy_from_slice(b"1\n");
            Ok(2)
        }
    }

    impl Write for SlowMeter {
        fn write(&mut self, piece: &[u8]) -> std::io::Result<usize> {
            self.heard.extend_from_slice(piece);
            Ok(piece.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    #[test]
    fn a_reading_waits_until_a_slow_meter_is_in_remote() {
        let mut meter = SlowMeter::default();
        assert_eq!(super::converse(&mut meter, "READ?", 3000).as_deref(), Ok("1"));
        assert_eq!(meter.heard, b"SYST:REM\n\x03*OPC?\nSYST:REM\nREAD?\nSYST:LOC\n");
        // a quick one is not taken to remote again, and a setting needs no small question
        let mut quick = SlowMeter { answers: 1, ..Default::default() };
        super::converse(&mut quick, ":MEASure:VOLTage?", 3000).expect("answered");
        assert_eq!(quick.heard, b"SYST:REM\n\x03*OPC?\n:MEASure:VOLTage?\nSYST:LOC\n");
        assert!(!super::measures("FUNCtion \"VOLT:DC\";:FUNCtion?") && super::measures("VOLT:RANG 1;:READ?"));
    }
}
