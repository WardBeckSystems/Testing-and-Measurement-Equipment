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

/// The families whose MEASure questions only read: they leave the instrument's function as it is. In every other family
/// (multimeters, source meters, counters) a MEASure or CONFigure message sets the instrument up anew, which puts test
/// current into the probes for continuity or diode test.
const MEASURE_ONLY_READS: [&str; 6] = ["Distortion", "Load", "Oscilloscope", "Power", "Spectrum", "TestSet"];

/// Tells if a message may set up the instrument of a family anew, which a snapshot does not do. A family not known is
/// taken for a meter.
fn switches_function(family: &str, message: &str) -> bool {
    let message = message.to_ascii_uppercase();
    !MEASURE_ONLY_READS.contains(&family) && (message.contains("MEAS") || message.contains("CONF"))
}

/// What a snapshot asks of a model's groups: each group's name, its questions and the names of its values.
fn planned(family: &str, groups: Vec<Value>) -> Vec<(String, Vec<String>, Vec<String>)> {
    let mut asked = HashSet::new();
    groups
        .into_iter()
        .filter_map(|group| {
            let messages: Vec<&str> = group["messages"].as_array()?.iter().filter_map(Value::as_str).collect();
            // the biggest group repeats the others; a message is asked once
            if group["name"] == "GRAB" || messages.iter().any(|message| switches_function(family, message)) || !asked.insert(messages.join(";")) {
                return None;
            }
            // the questions of the messages, in the order their answers come back
            let questions = messages.iter().flat_map(|message| message.split(';')).filter(|part| part.contains('?')).map(str::to_owned).collect();
            Some((group["name"].as_str()?.to_owned(), questions, group["fields"].as_array().map(|fields| fields.iter().filter_map(Value::as_str).map(str::to_owned).collect()).unwrap_or_default()))
        })
        .collect()
}

/// Starts a snapshot, unless one runs.
pub fn take(identifier: &str, model: String) -> Result<(), String> {
    let groups = planned(&crate::groups::family_of(&model), crate::instruments::groups(identifier)?);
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

#[cfg(test)]
mod tests {
    use serde_json::{json, Value};

    /// The groups a snapshot sends of a command file, with their messages.
    fn sent(family: &str, file: &Value) -> Vec<String> {
        let groups = crate::groups::groups_in(file);
        let names: Vec<String> = super::planned(family, groups.clone()).into_iter().map(|(name, _, _)| name).collect();
        groups
            .iter()
            .filter(|group| names.iter().any(|name| group["name"] == name.as_str()))
            .flat_map(|group| group["messages"].as_array().cloned().unwrap_or_default())
            .filter_map(|message| message.as_str().map(str::to_ascii_uppercase))
            .collect()
    }

    fn file() -> Value {
        json!({ "endpoints": { "nab": {
            "Continuity": { "scpi": "MEASure:CONTinuity?" },
            "Diode": { "scpi": "MEASure:DIODe?" },
            "Voltage": { "scpi": ":measure:voltage:dc?" },
            "Configure": { "scpi": "CONFigure:CONTinuity;:READ?" },
            "Function": { "scpi": "FUNCtion?" },
            "GRAB": { "scpi": "MEAS:DIOD?" },
        } } })
    }

    #[test]
    fn a_meter_is_never_set_up_anew() {
        // every family of meters, and a model whose family is not known
        for family in ["DMM", "SMU", "Counter", "DAQ", "LCR", ""] {
            assert_eq!(sent(family, &file()), ["FUNCTION?"], "{family}");
        }
    }

    #[test]
    fn a_scope_still_reads_its_measurements() {
        assert!(sent("Oscilloscope", &file()).iter().any(|message| message.starts_with("MEAS")));
    }

    /// Over the command files installed on this computer (`install.sh`), if there are any.
    #[test]
    fn no_installed_multimeter_table_measures_or_configures() {
        let home = std::env::var("HOME").unwrap_or_default();
        let folder = std::env::var("TEST_EQUIPMENT_COMMANDS").map(std::path::PathBuf::from).unwrap_or_else(|_| std::path::Path::new(&home).join(".config/test-equipment-host/visa"));
        let mut tables = 0;
        for model in std::fs::read_dir(folder.join("DMM")).into_iter().flatten().flatten() {
            let name = model.file_name().to_string_lossy().into_owned();
            let Ok(bytes) = std::fs::read(model.path().join(format!("{name}.api.json"))) else { continue };
            let messages = sent("DMM", &serde_json::from_slice(&bytes).expect("a command file"));
            assert!(!messages.is_empty(), "{name}: nothing asked");
            assert!(messages.iter().all(|message| !message.contains("MEAS") && !message.contains("CONF")), "{name}");
            tables += 1;
        }
        println!("multimeter tables checked: {tables}");
    }
}
