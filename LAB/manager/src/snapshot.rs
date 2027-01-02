//! A snapshot of an instrument: every NAB group of its model asked once, in the background, each value kept beside its
//! name. The GET commands of the same files are these same questions.
//!
//! A whole snapshot asks every group. A steady snapshot asks only the groups that leave the instrument as it is: it
//! leaves out a group that sets something before it asks (which waveform, which measurement source) or that starts a
//! measurement (`READ?`, and `MEASure` on an instrument that sets itself up for it). The values of those groups stay from
//! the last whole snapshot, each marked `held`. Why: the face asks again by itself on a timer, and only a person's
//! press may change what the instrument does.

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
    /// Why the last snapshot gave up before its end; empty when it did not.
    stopped: String,
}

fn all() -> &'static Mutex<HashMap<String, Snapshot>> {
    static ALL: OnceLock<Mutex<HashMap<String, Snapshot>>> = OnceLock::new();
    ALL.get_or_init(Mutex::default)
}

/// The last snapshot of the instrument, as far as it got.
pub fn state(identifier: &str) -> Value {
    let snapshot = all().lock().expect("the snapshots").get(identifier).cloned().unwrap_or_default();
    json!({ "running": snapshot.running, "done": snapshot.done, "total": snapshot.total, "readings": snapshot.readings, "stopped": snapshot.stopped })
}

/// Puts `readings` (`{question, value}`, read back after a setting) in place of what the last snapshot has of the same
/// questions.
pub fn correct(identifier: &str, readings: &[Value]) {
    let mut snapshots = all().lock().expect("the snapshots");
    let Some(snapshot) = snapshots.get_mut(identifier) else { return };
    let plain = |question: &Value| question.as_str().unwrap_or_default().trim_start_matches(':').to_ascii_uppercase();
    for held in &mut snapshot.readings {
        if let Some(fresh) = readings.iter().find(|reading| plain(&reading["question"]) == plain(&held["question"])) {
            held["value"] = fresh["value"].clone();
        }
    }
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

/// Tells if one part of a message changes the instrument by being sent: a question that clears what it reports (the
/// event status register, the error queue, the event registers of SCPI (Standard Commands for Programmable
/// Instruments)), or a command that triggers, initiates or aborts a measurement.
fn disturbs(part: &str) -> bool {
    // a reading that a person's press takes, as READ? is
    if crate::groups::TRIGGERED_READINGS.contains(&part) {
        return false;
    }
    let header = part.split_whitespace().next().unwrap_or_default().to_ascii_uppercase();
    let header = header.trim_start_matches(':');
    let Some(question) = header.strip_suffix('?') else {
        return ["*TRG", "TRIG", "INIT", "ABOR"].iter().any(|word| header.starts_with(word)) && !header.contains(":SOUR");
    };
    let nodes: Vec<&str> = question.split(':').collect();
    let first = nodes[0];
    let last = nodes[nodes.len() - 1];
    // the condition and the enable registers only report; the event register is emptied by its reading, and is the one
    // meant when no register is named
    let status_event = first.starts_with("STAT")
        && nodes.len() > 1
        && (last.starts_with("EVEN") || (nodes.len() == 2 && (last.starts_with("OPER") || last.starts_with("QUES"))));
    let error_queue = first.starts_with("SYST") && nodes.iter().any(|node| node.starts_with("ERR"));
    question == "*ESR" || error_queue || status_event
}

/// The families whose MEASure questions read a value the instrument holds anyway, and change nothing of it. On an
/// oscilloscope or an analyzer a MEASure question makes its channel the measurement source or sets up the measurement.
const MEASURE_CHANGES_NOTHING: [&str; 2] = ["Load", "Power"];

/// Tells if sending a message changes what the instrument does: a part that is a command, a question that starts a
/// measurement, or a MEASure question on a family that sets itself up for it.
fn changes_state(family: &str, message: &str) -> bool {
    message.split(';').any(|part| {
        let header = part.split_whitespace().next().unwrap_or_default().to_ascii_uppercase();
        let header = header.trim_start_matches(':');
        // a value that a script prints is only read
        if header.starts_with("PRINT(") {
            return false;
        }
        !header.ends_with('?') || header.starts_with("READ") || (header.starts_with("MEAS") && !MEASURE_CHANGES_NOTHING.contains(&family))
    })
}

/// One group a snapshot asks.
#[derive(Clone, Debug, PartialEq)]
struct Planned {
    name: String,
    /// The questions of its messages, in the order their answers come back.
    questions: Vec<String>,
    /// The names of its values.
    fields: Vec<String>,
    /// Asking it changes what the instrument does: only a whole snapshot asks it.
    changes: bool,
}

/// What a snapshot asks of a model's groups.
fn planned(family: &str, groups: Vec<Value>) -> Vec<Planned> {
    let mut asked = HashSet::new();
    groups
        .into_iter()
        .filter_map(|group| {
            let messages: Vec<&str> = group["messages"].as_array()?.iter().filter_map(Value::as_str).collect();
            // the biggest group repeats the others; a message is asked once
            if group["name"] == "GRAB" || messages.iter().any(|message| switches_function(family, message) || message.split(';').any(disturbs)) || !asked.insert(messages.join(";")) {
                return None;
            }
            let questions = messages.iter().flat_map(|message| message.split(';')).filter(|part| crate::groups::answers(part)).map(str::to_owned).collect();
            let fields = group["fields"].as_array().map(|fields| fields.iter().filter_map(Value::as_str).map(str::to_owned).collect()).unwrap_or_default();
            let changes = messages.iter().any(|message| changes_state(family, message));
            Some(Planned { name: group["name"].as_str()?.to_owned(), questions, fields, changes })
        })
        .collect()
}

/// Why a steady snapshot of a model with groups asks nothing.
const NOTHING_STEADY: &str = "every group of this model changes the instrument: read it with a press";

/// The values a steady snapshot starts with: those of the groups it does not ask, kept from the snapshot before.
fn held_from(readings: &[Value]) -> Vec<Value> {
    readings
        .iter()
        .filter(|reading| reading["changes"] == true)
        .cloned()
        .map(|mut reading| {
            reading["held"] = json!(true);
            reading
        })
        .collect()
}

/// Starts a snapshot, unless one runs: a `whole` one of every group, or a steady one of the groups that change nothing.
pub fn take(identifier: &str, model: String, whole: bool) -> Result<(), String> {
    let mut groups = planned(&crate::groups::family_of(&model), crate::instruments::groups(identifier)?);
    if groups.is_empty() {
        return Err("no NAB groups for this model".to_owned());
    }
    groups.retain(|group| whole || !group.changes);
    if groups.is_empty() {
        return Err(NOTHING_STEADY.to_owned());
    }
    {
        let mut snapshots = all().lock().expect("the snapshots");
        let snapshot = snapshots.entry(identifier.to_owned()).or_default();
        if snapshot.running {
            return Ok(());
        }
        let readings = if whole { Vec::new() } else { held_from(&snapshot.readings) };
        *snapshot = Snapshot { running: true, total: groups.len(), readings, ..Snapshot::default() };
    }
    let identifier = identifier.to_owned();
    thread::spawn(move || {
        read(&identifier, groups, |name| crate::instruments::nab(&identifier, name));
    });
    Ok(())
}

/// Asks each planned group with `ask` and keeps what comes back, giving up on an instrument that stays silent.
fn read(identifier: &str, groups: Vec<Planned>, mut ask: impl FnMut(&str) -> Result<String, String>) {
    let mut silent = 0;
    for Planned { name, questions, fields, changes } in groups {
        let answer = ask(&name);
        silent = if answer.is_ok() { 0 } else { silent + 1 };
        let mut snapshots = all().lock().expect("the snapshots");
        let snapshot = snapshots.entry(identifier.to_owned()).or_default();
        snapshot.done += 1;
        match answer {
            Ok(answer) => {
                for (index, value) in answer.split(';').enumerate() {
                    let field = fields.get(index).map(String::as_str).unwrap_or_default();
                    let question = questions.get(index).map(String::as_str).unwrap_or_default();
                    let mut reading = json!({ "group": name, "name": field, "question": question, "value": value });
                    if changes {
                        reading["changes"] = json!(true);
                    }
                    snapshot.readings.push(reading);
                }
            }
            Err(error) if silent >= MOST_SILENT => {
                snapshot.stopped = format!("gave up after {} of {} groups: {MOST_SILENT} in a row failed, the last ({name}) with: {error}", snapshot.done, snapshot.total);
                break;
            }
            Err(_) => {}
        }
    }
    all().lock().expect("the snapshots").entry(identifier.to_owned()).or_default().running = false;
}

#[cfg(test)]
mod tests {
    use serde_json::{json, Value};

    /// The groups a snapshot sends of a command file, with their messages.
    fn sent(family: &str, file: &Value) -> Vec<String> {
        let groups = crate::groups::groups_in(file);
        let names: Vec<String> = super::planned(family, groups.clone()).into_iter().map(|group| group.name).collect();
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

    #[test]
    fn nothing_that_clears_or_triggers_is_part_of_a_snapshot() {
        for part in ["*ESR?", "SYST:ERR?", "SYSTem:ERRor?", ":SYSTem:ERRor:NEXT?", "STAT:OPER?", "STAT:QUES:EVEN?", "STATus:QUEStionable:EVENt?", "STAT:CHAN:EVEN?", ":TRIGger", "*TRG", "INIT:IMM"] {
            assert!(super::disturbs(part), "{part}");
        }
        for part in ["*STB?", "*ESE?", "*OPC?", "*WAI", "STAT:OPER:COND?", "STAT:QUES:ENAB?", ":TRIGger:SOURce?", ":INITiate:CONTinuous?", ":FETCh?", ":MEASure:SOURce CHAN1", "PHASE:UNLOCK:ERROR:STATE?"] {
            assert!(!super::disturbs(part), "{part}");
        }
        let file = json!({ "endpoints": { "nab": {
            "Measure_Reading": { "scpi": ":TRIGger;*WAI;:FETCh?" },
            "Get_Error_Queue": { "scpi": ":SYSTem:ERRor?" },
            "Get_Esr": { "scpi": "*ESR?" },
            "lcr_reading": { "scpi": ":SENSe:FUNCtion?;:FETCh?" },
        } } });
        assert_eq!(sent("LCR", &file), [":SENSE:FUNCTION?;:FETCH?"]);
    }

    /// A list of planned groups with these names, one question each.
    fn named(count: usize) -> Vec<super::Planned> {
        (0..count).map(|number| super::Planned { name: format!("group {number}"), questions: vec!["*STB?".to_owned()], fields: vec!["status".to_owned()], changes: false }).collect()
    }

    #[test]
    fn a_group_that_sets_or_starts_something_is_marked() {
        for (family, message) in [("Oscilloscope", ":WAVeform:SOURce CHANnel1;:WAVeform:DATA?"), ("Oscilloscope", ":MEASure:VPP? CHANnel1"), ("Spectrum", ":MEASure:CHPower?"),
            ("DMM", "FUNCtion?;:READ?"), ("Counter", ":READ?"), ("", "read?")] {
            assert!(super::changes_state(family, message), "{family} {message}");
        }
        for (family, message) in [("Oscilloscope", ":CHANnel1:SCALe?;:CHANnel1:OFFSet?"), ("Power", "MEAS:VOLT?;:MEAS:CURR?"), ("Load", ":MEASure:VOLTage:DC?"), ("DMM", ":FETCh?"),
            ("Spectrum", ":TRACe1:DATA?;:FREQuency:STARt?"), ("LCR", ":FETCh:IMPedance:FORMatted?"), ("Audio", "SENSe1:DATA1?")] {
            assert!(!super::changes_state(family, message), "{family} {message}");
        }
        let file = json!({ "endpoints": { "nab": {
            "channel_settings_1": { "scpi": ":CHANnel1:SCALe?" },
            "waveform_1": { "scpi": ":WAVeform:SOURce CHANnel1;:WAVeform:DATA?" },
        } } });
        let marked: Vec<(String, bool)> = super::planned("Oscilloscope", crate::groups::groups_in(&file)).into_iter().map(|group| (group.name, group.changes)).collect();
        assert_eq!(marked, [("channel_settings_1".to_owned(), false), ("waveform_1".to_owned(), true)]);
    }

    #[test]
    fn a_steady_snapshot_keeps_what_only_a_press_reads() {
        let mut groups = named(2);
        groups[1].changes = true;
        super::all().lock().expect("the snapshots").insert("pressed".to_owned(), super::Snapshot { running: true, total: 2, ..Default::default() });
        super::read("pressed", groups, |name| Ok(if name == "group 1" { "7" } else { "1" }.to_owned()));
        let whole = super::state("pressed");
        assert_eq!(whole["readings"][1], json!({ "group": "group 1", "name": "status", "question": "*STB?", "value": "7", "changes": true }));
        assert_eq!(whole["readings"][0].get("changes"), None);
        let held = super::held_from(whole["readings"].as_array().expect("readings"));
        assert_eq!(held, [json!({ "group": "group 1", "name": "status", "question": "*STB?", "value": "7", "changes": true, "held": true })]);
        // the steady one after it: the held value first, then what was asked anew
        super::all().lock().expect("the snapshots").insert("pressed".to_owned(), super::Snapshot { running: true, total: 1, readings: held, ..Default::default() });
        super::read("pressed", named(1), |_| Ok("2".to_owned()));
        let steady = super::state("pressed");
        assert_eq!((steady["readings"][0]["value"].as_str(), steady["readings"][0]["held"].as_bool()), (Some("7"), Some(true)));
        assert_eq!((steady["readings"][1]["value"].as_str(), steady["readings"][1].get("held")), (Some("2"), None));
    }

    #[test]
    fn what_was_set_shows_in_the_last_snapshot() {
        let readings = vec![json!({ "question": ":CHANnel1:SCALe?", "value": "5" }), json!({ "question": "*STB?", "value": "0" })];
        super::all().lock().expect("the snapshots").insert("set".to_owned(), super::Snapshot { readings, ..Default::default() });
        super::correct("set", &[json!({ "question": "channel1:scale?", "value": "2" })]);
        super::correct("never read", &[]);
        let state = super::state("set");
        assert_eq!((state["readings"][0]["value"].as_str(), state["readings"][1]["value"].as_str()), (Some("2"), Some("0")));
    }

    /// The state a reading of `count` groups leaves behind, with a fake instrument.
    fn read_with(identifier: &str, count: usize, ask: impl FnMut(&str) -> Result<String, String>) -> Value {
        super::all().lock().expect("the snapshots").insert(identifier.to_owned(), super::Snapshot { running: true, total: count, ..Default::default() });
        super::read(identifier, named(count), ask);
        super::state(identifier)
    }

    #[test]
    fn answers_are_kept_beside_their_names() {
        let state = read_with("answering", 2, |_| Ok("16".to_owned()));
        assert_eq!(state["running"], false);
        assert_eq!(state["stopped"], "");
        assert_eq!(state["readings"][1], json!({ "group": "group 1", "name": "status", "question": "*STB?", "value": "16" }));
    }

    #[test]
    fn a_silent_instrument_is_given_up_and_the_snapshot_says_why() {
        let state = read_with("silent", 40, |_| Err("no answer".to_owned()));
        assert_eq!(state["running"], false);
        assert_eq!(state["done"], super::MOST_SILENT);
        assert_eq!(state["stopped"], "gave up after 15 of 40 groups: 15 in a row failed, the last (group 14) with: no answer");
    }

    #[test]
    fn an_answer_starts_the_count_of_silence_again() {
        let mut number = 0;
        let state = read_with("now and then", 40, |_| {
            number += 1;
            if number % 10 == 0 { Ok("1".to_owned()) } else { Err("no answer".to_owned()) }
        });
        assert_eq!(state["done"], 40);
        assert_eq!(state["stopped"], "");
    }

    /// Tells if a header starts a self-test or a calibration, written apart from `instruments::acts` so one checks the other.
    fn tests_or_calibrates(header: &str) -> bool {
        let header = header.to_ascii_uppercase();
        let nodes: Vec<&str> = header.trim_start_matches(':').trim_end_matches('?').split(':').collect();
        let reads = ["DATE", "LABEL", "SWITCH", "TIME", "STATE", "COUNT", "STRING", "VALUE"];
        let calibrates = ["*CAL", "CAL", "CALIBRATE", "CALIBRATION"].contains(&nodes[0]) && !reads.contains(&nodes[nodes.len() - 1]);
        nodes.iter().any(|node| *node == "*TST" || *node == "TST") || calibrates
    }

    /// Over every model of the command files: `TEST_EQUIPMENT_COMMANDS`, or those `install.sh` put on this computer. With
    /// the variable set (as the continuous integration does) there must be files to check.
    #[test]
    fn no_model_has_a_group_that_tests_or_calibrates() {
        assert!(tests_or_calibrates("*TST?") && tests_or_calibrates("CAL:ALL?") && !tests_or_calibrates("CAL:COUNT?") && !tests_or_calibrates(":CALCulate:DATA?"));
        let named = std::env::var("TEST_EQUIPMENT_COMMANDS").ok().map(std::path::PathBuf::from);
        let folder = named.clone().unwrap_or_else(|| std::path::Path::new(&std::env::var("HOME").unwrap_or_default()).join(".config/test-equipment-host/visa"));
        let mut tables = 0;
        for family in std::fs::read_dir(folder).into_iter().flatten().flatten() {
            for model in std::fs::read_dir(family.path()).into_iter().flatten().flatten() {
                let name = model.file_name().to_string_lossy().into_owned();
                let Ok(bytes) = std::fs::read(model.path().join(format!("{name}.api.json"))) else { continue };
                let file: Value = serde_json::from_slice(&bytes).expect("a command file");
                for group in crate::groups::groups_in(&file) {
                    for message in group["messages"].as_array().into_iter().flatten().filter_map(Value::as_str) {
                        for part in message.split(';') {
                            assert!(!tests_or_calibrates(part.split_whitespace().next().unwrap_or_default()), "{name}: {part}");
                        }
                    }
                }
                tables += 1;
            }
        }
        assert!(named.is_none() || tables > 0, "no command files in the folder named");
        println!("tables checked: {tables}");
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
