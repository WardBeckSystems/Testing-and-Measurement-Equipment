//! A six-axis puck (3Dconnexion SpaceNavigator, or whatever the kernel reports the same way), read from its event node
//! as APK.plugin.monitor.SPACENAVIGATOR reads it: six axes and two buttons. It is only read, never grabbed.

use serde_json::{json, Value};
use std::fs::File;
use std::io::Read;
use std::path::PathBuf;
use std::sync::{Mutex, OnceLock};
use std::thread;
use std::time::{Duration, Instant};

/// Full travel of an axis, and the travel around rest that is read as rest.
const FULL_SCALE: f64 = 350.0;
const DEAD_BAND: i32 = 4;
/// The kernel's event types and the first button code.
const BUTTON: u16 = 1;
const RELATIVE: u16 = 2;
const ABSOLUTE: u16 = 3;
const FIRST_BUTTON: u16 = 0x100;
const AXES: [&str; 6] = ["x", "y", "z", "pitch", "roll", "yaw"];

#[derive(Default)]
struct Position {
    axes: [i32; 6],
    buttons: [bool; 2],
    moved: Option<Instant>,
}

fn position() -> &'static Mutex<Position> {
    static POSITION: OnceLock<Mutex<Position>> = OnceLock::new();
    POSITION.get_or_init(|| {
        thread::spawn(follow);
        Mutex::default()
    })
}

/// The bits of a capability file of `/sys`, lowest word last.
fn has_bit(words: &str, bit: usize) -> bool {
    let word = words.split_whitespace().rev().nth(bit / 64).and_then(|word| u64::from_str_radix(word, 16).ok());
    word.is_some_and(|word| word & (1 << (bit % 64)) != 0)
}

/// The first event node with six axes and a button, and its name.
pub fn find() -> Option<(PathBuf, String)> {
    let mut nodes: Vec<PathBuf> = std::fs::read_dir("/sys/class/input").ok()?.flatten().map(|entry| entry.path()).collect();
    nodes.sort();
    nodes.into_iter().find_map(|node| {
        let number = node.file_name()?.to_str()?.strip_prefix("event")?.to_owned();
        let capability = |name: &str| std::fs::read_to_string(node.join("device/capabilities").join(name)).unwrap_or_default();
        let six = |words: &str| (0..6).all(|axis| has_bit(words, axis));
        let buttons = has_bit(&capability("key"), usize::from(FIRST_BUTTON));
        (buttons && (six(&capability("rel")) || six(&capability("abs")))).then(|| {
            let name = std::fs::read_to_string(node.join("device/name")).unwrap_or_default().trim().to_owned();
            (PathBuf::from(format!("/dev/input/event{number}")), name)
        })
    })
}

/// Keeps the position from the node's events; looks again after the puck is unplugged.
fn follow() {
    loop {
        if let Some(mut node) = find().and_then(|(path, _)| File::open(path).ok()) {
            // struct input_event: two words of time, type, code, value
            let mut event = [0u8; 24];
            while node.read_exact(&mut event).is_ok() {
                let kind = u16::from_ne_bytes([event[16], event[17]]);
                let code = u16::from_ne_bytes([event[18], event[19]]);
                let value = i32::from_ne_bytes([event[20], event[21], event[22], event[23]]);
                if let Ok(mut position) = position().lock() {
                    take(&mut position, kind, code, value);
                }
            }
        }
        thread::sleep(Duration::from_secs(2));
    }
}

fn take(position: &mut Position, kind: u16, code: u16, value: i32) {
    match kind {
        RELATIVE | ABSOLUTE if code < 6 => {
            position.axes[usize::from(code)] = if value.abs() <= DEAD_BAND { 0 } else { value };
            position.moved = Some(Instant::now());
        }
        BUTTON if (FIRST_BUTTON..FIRST_BUTTON + 2).contains(&code) => position.buttons[usize::from(code - FIRST_BUTTON)] = value != 0,
        _ => {}
    }
}

/// The puck's axes, -1 to 1, and its buttons; a puck that stopped reporting is at rest.
pub fn state() -> Value {
    let Some((_, name)) = find() else { return json!({ "present": false }) };
    let position = position().lock().expect("the puck's position");
    let moving = position.moved.is_some_and(|moved| moved.elapsed() < Duration::from_millis(250));
    let axes: serde_json::Map<String, Value> = AXES
        .iter()
        .zip(position.axes)
        .map(|(axis, raw)| ((*axis).to_owned(), json!(if moving { (f64::from(raw) / FULL_SCALE).clamp(-1.0, 1.0) } else { 0.0 })))
        .collect();
    json!({ "present": true, "name": name, "axes": axes, "buttons": position.buttons, "moving": moving })
}

#[cfg(test)]
mod tests {
    #[test]
    fn reads_capability_bits_and_events() {
        assert!(super::has_bit("3f", 5));
        assert!(!super::has_bit("3f", 6));
        assert!(super::has_bit("3 0 0 0 0", 256));
        let mut position = super::Position::default();
        super::take(&mut position, super::RELATIVE, 0, 200);
        super::take(&mut position, super::RELATIVE, 1, 3);
        super::take(&mut position, super::BUTTON, 0x101, 1);
        assert_eq!((position.axes[0], position.axes[1], position.buttons), (200, 0, [false, true]));
    }
}
