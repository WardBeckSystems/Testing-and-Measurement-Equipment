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
    /// When a relative axis last reported. None for an absolute axis, whose value stands until it reports again.
    relative_seen: [Option<Instant>; 6],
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

/// How long an axis or the whole puck counts as moving after its last event.
const AT_REST_AFTER: Duration = Duration::from_millis(250);

/// Takes each event of an event node until the node ends or fails (the puck is unplugged).
fn follow_node(mut node: impl Read, position: &Mutex<Position>) {
    // struct input_event: two words of time, type, code, value
    let mut event = [0u8; 24];
    while node.read_exact(&mut event).is_ok() {
        let kind = u16::from_ne_bytes([event[16], event[17]]);
        let code = u16::from_ne_bytes([event[18], event[19]]);
        let value = i32::from_ne_bytes([event[20], event[21], event[22], event[23]]);
        if let Ok(mut position) = position.lock() {
            take(&mut position, kind, code, value);
        }
    }
}

/// Keeps the position from the node's events; looks again after the puck is unplugged.
fn follow() {
    loop {
        if let Some(node) = find().and_then(|(path, _)| File::open(path).ok()) {
            follow_node(node, position());
        }
        thread::sleep(Duration::from_secs(2));
    }
}

fn take(position: &mut Position, kind: u16, code: u16, value: i32) {
    match kind {
        RELATIVE | ABSOLUTE if code < 6 => {
            position.axes[usize::from(code)] = if value.abs() <= DEAD_BAND { 0 } else { value };
            position.moved = Some(Instant::now());
            position.relative_seen[usize::from(code)] = (kind == RELATIVE).then(Instant::now);
        }
        BUTTON if (FIRST_BUTTON..FIRST_BUTTON + 2).contains(&code) => position.buttons[usize::from(code - FIRST_BUTTON)] = value != 0,
        _ => {}
    }
}

/// The puck's axes, -1 to 1, and its buttons; a puck that stopped reporting is at rest.
pub fn state() -> Value {
    let Some((_, name)) = find() else { return json!({ "present": false }) };
    let position = position().lock().expect("the puck's position");
    state_of(&name, &position, Instant::now())
}

/// What `state` says of a position at the time `now`.
///
/// The kernel drops a relative event of value 0, so an axis that came back to rest says nothing: a relative axis that
/// has not reported for a while is at rest, also while another axis still moves.
fn state_of(name: &str, position: &Position, now: Instant) -> Value {
    let recent = |moment: Instant| now.saturating_duration_since(moment) < AT_REST_AFTER;
    let moving = position.moved.is_some_and(recent);
    let axes: serde_json::Map<String, Value> = AXES
        .iter()
        .enumerate()
        .map(|(place, axis)| {
            let live = moving && position.relative_seen[place].is_none_or(recent);
            let value = if live { (f64::from(position.axes[place]) / FULL_SCALE).clamp(-1.0, 1.0) } else { 0.0 };
            ((*axis).to_owned(), json!(value))
        })
        .collect();
    json!({ "present": true, "name": name, "axes": axes, "buttons": position.buttons, "moving": moving })
}

#[cfg(test)]
mod tests {
    use super::*;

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

    /// A stand-in event node: the bytes the kernel would give for these (type, code, value) events.
    fn node(events: &[(u16, u16, i32)]) -> std::io::Cursor<Vec<u8>> {
        let mut bytes = Vec::new();
        for (kind, code, value) in events {
            bytes.extend_from_slice(&[0; 16]);
            bytes.extend_from_slice(&kind.to_ne_bytes());
            bytes.extend_from_slice(&code.to_ne_bytes());
            bytes.extend_from_slice(&value.to_ne_bytes());
        }
        std::io::Cursor::new(bytes)
    }

    /// Gives the state after a stand-in node's events, `later` after the last one.
    fn state_after(events: &[(u16, u16, i32)], later: Duration) -> Value {
        let position = Mutex::new(Position::default());
        follow_node(node(events), &position);
        let position = position.lock().unwrap();
        state_of("stand-in", &position, Instant::now() + later)
    }

    #[test]
    fn each_axis_moves_both_ways_to_full_scale() {
        for (code, axis) in AXES.iter().enumerate() {
            for (raw, expected) in [(175, 0.5), (-175, -0.5), (350, 1.0), (-900, -1.0), (DEAD_BAND, 0.0), (-DEAD_BAND, 0.0)] {
                let state = state_after(&[(RELATIVE, code as u16, raw)], Duration::ZERO);
                assert_eq!(state["axes"][*axis], expected, "{axis} at {raw}");
                for other in AXES.iter().filter(|other| *other != axis) {
                    assert_eq!(state["axes"][*other], 0.0, "{other} is at rest while {axis} moves");
                }
            }
        }
    }

    #[test]
    fn both_buttons_go_down_and_up() {
        let down = state_after(&[(BUTTON, FIRST_BUTTON, 1), (BUTTON, FIRST_BUTTON + 1, 1)], Duration::ZERO);
        assert_eq!(down["buttons"], json!([true, true]));
        let up = state_after(&[(BUTTON, FIRST_BUTTON, 1), (BUTTON, FIRST_BUTTON, 0)], Duration::ZERO);
        assert_eq!(up["buttons"], json!([false, false]));
    }

    #[test]
    fn a_relative_axis_that_stops_reporting_rests_while_another_moves() {
        let position = Mutex::new(Position::default());
        follow_node(node(&[(RELATIVE, 0, 200)]), &position);
        std::thread::sleep(AT_REST_AFTER + Duration::from_millis(20));
        follow_node(node(&[(RELATIVE, 4, 100)]), &position);
        let state = state_of("stand-in", &position.lock().unwrap(), Instant::now());
        assert_eq!((state["axes"]["x"].as_f64(), state["moving"].as_bool()), (Some(0.0), Some(true)));
        assert!(state["axes"]["roll"].as_f64().unwrap() > 0.2);
        let rest = state_of("stand-in", &position.lock().unwrap(), Instant::now() + AT_REST_AFTER);
        assert_eq!((rest["axes"]["roll"].as_f64(), rest["moving"].as_bool()), (Some(0.0), Some(false)));
    }
}
