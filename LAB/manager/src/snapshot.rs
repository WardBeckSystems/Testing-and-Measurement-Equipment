//! A snapshot of an instrument: every NAB group of its model asked once, in the background, each value kept beside its
//! name. The GET commands of the same files are these same questions.

use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::sync::{Mutex, OnceLock};
use std::thread;

/// After this many groups with no answer in a row the instrument is taken for gone.
const MOST_SILENT: usize = 15;

#[derive(Clone, Default)]
struct Snapshot {
    running: bool,
    done: usize,
    total: usize,
    readings: Vec<Value>,
}

fn all() -> &'static Mutex<HashMap<String, Snapshot>> {
    static ALL: OnceLock<Mutex<HashMap<String, Snapshot>>> = OnceLock::new();
    ALL.get_or_init(Mutex::default)
}

/// The last snapshot of the instrument, as far as it got.
pub fn state(identifier: &str) -> Value {
    let snapshot = all().lock().expect("the snapshots").get(identifier).cloned().unwrap_or_default();
    json!({ "running": snapshot.running, "done": snapshot.done, "total": snapshot.total, "readings": snapshot.readings })
}

/// Tells if a group would switch a multimeter to another function, which a snapshot does not do.
fn switches_function(model: &str, message: &str) -> bool {
    model.starts_with("344") && message.to_ascii_uppercase().contains("MEAS")
}

/// Starts a snapshot, unless one runs.
pub fn take(identifier: &str, model: String) -> Result<(), String> {
    let mut asked = HashSet::new();
    let groups: Vec<(String, Vec<String>, Vec<String>)> = crate::instruments::groups(identifier)?
        .into_iter()
        .filter_map(|group| {
            let messages: Vec<&str> = group["messages"].as_array()?.iter().filter_map(Value::as_str).collect();
            // the biggest group repeats the others; a message is asked once
            if group["name"] == "GRAB" || messages.iter().any(|message| switches_function(&model, message)) || !asked.insert(messages.join(";")) {
                return None;
            }
            // the questions of the messages, in the order their answers come back
            let questions = messages.iter().flat_map(|message| message.split(';')).filter(|part| part.contains('?')).map(str::to_owned).collect();
            Some((group["name"].as_str()?.to_owned(), questions, group["fields"].as_array().map(|fields| fields.iter().filter_map(Value::as_str).map(str::to_owned).collect()).unwrap_or_default()))
        })
        .collect();
    if groups.is_empty() {
        return Err("no NAB groups for this model".to_owned());
    }
    {
        let mut snapshots = all().lock().expect("the snapshots");
        let snapshot = snapshots.entry(identifier.to_owned()).or_default();
        if snapshot.running {
            return Ok(());
        }
        *snapshot = Snapshot { running: true, total: groups.len(), ..Snapshot::default() };
    }
    let identifier = identifier.to_owned();
    thread::spawn(move || {
        let mut silent = 0;
        for (name, questions, fields) in groups {
            let answer = crate::instruments::nab(&identifier, &name);
            silent = if answer.is_ok() { 0 } else { silent + 1 };
            let mut snapshots = all().lock().expect("the snapshots");
            let snapshot = snapshots.entry(identifier.clone()).or_default();
            snapshot.done += 1;
            if let Ok(answer) = answer {
                for (index, value) in answer.split(';').enumerate() {
                    let field = fields.get(index).map(String::as_str).unwrap_or_default();
                    let question = questions.get(index).map(String::as_str).unwrap_or_default();
                    snapshot.readings.push(json!({ "group": name, "name": field, "question": question, "value": value }));
                }
            }
            if silent >= MOST_SILENT {
                break;
            }
        }
        all().lock().expect("the snapshots").entry(identifier).or_default().running = false;
    });
    Ok(())
}
