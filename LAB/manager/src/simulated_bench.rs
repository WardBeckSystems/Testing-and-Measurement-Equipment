//! The simulated bench: one pretended instrument for each bucket of the LAB TEST BENCH, on the loopback, asked by the
//! same code that asks a real one (identity, a whole snapshot, a steady snapshot). The instruments are the files of
//! `LAB/simulator`: the model each bucket was built for, its identity in the form its maker's manual gives, and the
//! answers to the questions its command table asks. They are written by hand from the manuals. They are not recordings
//! of an instrument, so they prove the path and the spellings, not the instrument.
//!
//! With `LAB_RECORD_SNAPSHOTS=<folder>` each snapshot is also written to `<folder>/<bucket>.json`: the fixtures of the
//! console's screen check (`tools/check-lab-readings.mjs` of the XTM (Ward-Beck XTM console)).

use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::io::{BufRead, BufReader, Write};
use std::net::{SocketAddrV4, TcpListener};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// The pretended instruments, as their files are.
const FILES: [&str; 12] = [
    include_str!("../../simulator/scope.json"),
    include_str!("../../simulator/spectrum.json"),
    include_str!("../../simulator/multimeter.json"),
    include_str!("../../simulator/function.json"),
    include_str!("../../simulator/signal.json"),
    include_str!("../../simulator/supply.json"),
    include_str!("../../simulator/load.json"),
    include_str!("../../simulator/impedance.json"),
    include_str!("../../simulator/logic.json"),
    include_str!("../../simulator/counter.json"),
    include_str!("../../simulator/audio.json"),
    include_str!("../../simulator/network.json"),
];

/// One node of a header or one argument, as its letters in capitals and its number.
fn letters_and_number(node: &str) -> (String, &str) {
    let letters = node.trim_end_matches(|character: char| character.is_ascii_digit());
    (letters.to_ascii_uppercase(), &node[letters.len()..])
}

/// Tells if `sent` is the node `short` in its short or its long spelling: `CHANnel1` and `CHAN1` are `CHAN1`.
fn same_node(short: &str, sent: &str) -> bool {
    let (short_letters, short_number) = letters_and_number(short);
    let (sent_letters, sent_number) = letters_and_number(sent);
    short_number == sent_number && !short_letters.is_empty() && sent_letters.starts_with(&short_letters) || short.eq_ignore_ascii_case(sent)
}

/// A message part in pieces: the nodes of its header, its arguments, and whether it asks. A first node `SENSe` or
/// `SOURce` with no number is left out, as an instrument takes a header with it or with none.
fn pieces(text: &str) -> (Vec<String>, Vec<String>, bool) {
    let mut words = text.trim().trim_start_matches(':').splitn(2, char::is_whitespace);
    let header = words.next().unwrap_or_default();
    let mut nodes: Vec<String> = header.trim_end_matches('?').split(':').map(str::to_owned).collect();
    let first = nodes[0].to_ascii_uppercase();
    if nodes.len() > 1 && (first.starts_with("SENS") || first.starts_with("SOUR")) && !first.ends_with(|character: char| character.is_ascii_digit()) {
        nodes.remove(0);
    }
    let arguments = words.next().unwrap_or_default().split(',').map(|argument| argument.trim().to_owned()).filter(|argument| !argument.is_empty()).collect();
    (nodes, arguments, header.ends_with('?'))
}

/// Tells if the message part `sent` is `short`: a header in its short spelling, and its arguments if it names any.
fn same_message(short: &str, sent: &str) -> bool {
    let (short_nodes, short_arguments, short_asks) = pieces(short);
    let (sent_nodes, sent_arguments, sent_asks) = pieces(sent);
    let same = |short: &[String], sent: &[String]| short.len() == sent.len() && short.iter().zip(sent).all(|(short, sent)| same_node(short, sent));
    short_asks == sent_asks && same(&short_nodes, &sent_nodes) && (short_arguments.is_empty() || same(&short_arguments, &sent_arguments))
}

/// The value named `name` in a list such as `points=200,cycles=2`.
fn named_number(list: &str, name: &str, otherwise: f64) -> f64 {
    list.split(',').filter_map(|pair| pair.split_once('=')).find(|(found, _)| *found == name).and_then(|(_, value)| value.parse().ok()).unwrap_or(otherwise)
}

/// A list of numbers behind a block header, as an instrument sends its points in text.
fn in_a_block(numbers: &[String]) -> String {
    let body = numbers.join(",");
    format!("#9{:09} {body}", body.len() + 1)
}

/// An answer of the file: its text, or the points it describes. `sine:` is a waveform in volts, `peak:` a spectrum
/// trace (a floor with one peak) in the level unit, `slope:` the pairs of a network trace (a level that falls, each
/// with its zero second value).
fn answer_of(written: &str) -> String {
    let Some((shape, list)) = written.split_once(':').filter(|(shape, _)| ["sine", "square", "peak", "slope"].contains(shape)) else {
        return written.to_owned();
    };
    let points = named_number(list, "points", 200.0) as usize;
    let along = |index: usize| index as f64 / (points.max(2) - 1) as f64;
    let numbers: Vec<String> = (0..points)
        .map(|index| match shape {
            "sine" | "square" => {
                let turn = (along(index) * named_number(list, "cycles", 2.0) * std::f64::consts::TAU).sin();
                let level = if shape == "square" { turn.signum() } else { turn };
                format!("{:+.3E}", named_number(list, "offset", 0.0) + named_number(list, "amplitude", 1.0) * level)
            }
            "peak" => {
                let away = (along(index) - named_number(list, "at", 0.5)) * named_number(list, "sharpness", 60.0);
                let ripple = ((index * 37) % 11) as f64 * 0.3;
                let floor = named_number(list, "floor", -90.0);
                format!("{:+.2E}", floor + ripple + (named_number(list, "top", -20.0) - floor) / (1.0 + away * away))
            }
            _ => format!("{:+.4E},+0.0000E+00", named_number(list, "from", 0.0) + (named_number(list, "to", -40.0) - named_number(list, "from", 0.0)) * along(index).powi(2)),
        })
        .collect();
    if shape == "slope" { numbers.join(",") } else { in_a_block(&numbers) }
}

/// What a pretended instrument heard and how it answered.
#[derive(Default)]
struct Heard {
    /// Each line sent to it.
    lines: Vec<String>,
    /// The questions it had no answer of its own for, and answered with the file's `otherwise`.
    unknown: BTreeSet<String>,
}

/// The answer of `instrument` to one question, after the commands in `settings`: an answer of the file for the last
/// setting first (`WAV:DATA?@WAV:SOUR CHAN1`), then one for the question alone.
fn answer_to(instrument: &Value, question: &str, settings: &BTreeMap<String, String>, heard: &Mutex<Heard>) -> String {
    if question.trim().eq_ignore_ascii_case("*IDN?") {
        return instrument["identity"].as_str().unwrap_or_default().to_owned();
    }
    let answers = instrument["answers"].as_object().cloned().unwrap_or_default();
    let found = answers.iter().find(|(written, _)| match written.split_once('@') {
        Some((asked, setting)) => same_message(asked, question) && settings.values().any(|sent| same_message(setting, sent)),
        None => false,
    });
    let found = found.or_else(|| answers.iter().find(|(written, _)| !written.contains('@') && same_message(written, question)));
    match found {
        Some((_, answer)) => answer_of(answer.as_str().unwrap_or_default()),
        None => {
            heard.lock().expect("what was heard").unknown.insert(question.trim().to_owned());
            instrument["otherwise"].as_str().unwrap_or("0").to_owned()
        }
    }
}

/// Starts the pretended `instrument` on a free loopback port: each part of a line that asks is answered, the answers
/// of one line joined with `;` as an instrument joins them; a part that is a command is kept as the last setting of
/// its header.
fn start(instrument: Value) -> (SocketAddrV4, Arc<Mutex<Heard>>) {
    let listener = TcpListener::bind("127.0.0.1:0").expect("a free port");
    let address: SocketAddrV4 = listener.local_addr().expect("an address").to_string().parse().expect("IPv4");
    let heard = Arc::new(Mutex::new(Heard::default()));
    let kept = heard.clone();
    std::thread::spawn(move || {
        let mut settings: BTreeMap<String, String> = BTreeMap::new();
        for stream in listener.incoming().flatten() {
            let mut lines = BufReader::new(stream);
            let mut line = String::new();
            while lines.read_line(&mut line).is_ok_and(|count| count > 0) {
                kept.lock().expect("what was heard").lines.push(line.trim().to_owned());
                let mut answers = Vec::new();
                for part in line.trim().split(';') {
                    let header = part.split_whitespace().next().unwrap_or_default();
                    if header.ends_with('?') {
                        answers.push(answer_to(&instrument, part, &settings, &kept));
                    } else {
                        settings.insert(header.to_ascii_uppercase(), part.to_owned());
                    }
                }
                if !answers.is_empty() {
                    let _ = lines.get_mut().write_all(format!("{}\n", answers.join(";")).as_bytes());
                }
                line.clear();
            }
        }
    });
    (address, heard)
}

/// Takes one snapshot of the listed instrument and waits for its end.
fn snapshot_of(identifier: &str, model: &str, whole: bool) -> Value {
    crate::snapshot::take(identifier, model.to_owned(), whole).expect("a snapshot starts");
    let started = Instant::now();
    loop {
        let state = crate::snapshot::state(identifier);
        if state["running"] == false {
            return state;
        }
        assert!(started.elapsed() < Duration::from_secs(120), "the snapshot of {model} did not end");
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// The parts of the lines heard that are commands, and those that start a measurement.
fn commands_and_starts(lines: &[String]) -> (Vec<String>, Vec<String>) {
    let parts = || lines.iter().flat_map(|line| line.split(';')).map(str::to_owned);
    let header = |part: &String| part.split_whitespace().next().unwrap_or_default().trim_start_matches(':').to_ascii_uppercase();
    (parts().filter(|part| !header(part).ends_with('?')).collect(), parts().filter(|part| header(part).starts_with("READ")).collect())
}

/// The value read for the question `short`, among `readings`.
fn value_for<'readings>(readings: &'readings [Value], short: &str) -> Option<&'readings str> {
    readings.iter().find(|reading| same_message(short, reading["question"].as_str().unwrap_or_default())).and_then(|reading| reading["value"].as_str())
}

/// Lists the pretended instrument as a scan would, and gives its entry.
fn listed(address: SocketAddrV4) -> Value {
    let address = crate::addresses::Address::Network(address);
    let mut entry = crate::instruments::address_entry(address, crate::instruments::identify(address), None);
    // the loopback is this computer's own, so as an address set by hand it would be asked nothing
    entry["manual"] = json!(false);
    crate::instruments::list_for_test(entry.clone());
    entry
}

/// Runs one pretended instrument through the host, checks what the host read and what it sent, and gives the fixture
/// of the console's screen check. Gives nothing for a model whose command file is not on this computer.
fn run(instrument: &Value) -> Option<Value> {
    let bucket = instrument["bucket"].as_str().expect("a bucket");
    let (address, heard) = start(instrument.clone());
    let entry = listed(address);
    let (identifier, model) = (entry["id"].as_str().expect("an identifier"), entry["model"].as_str().expect("a model"));
    assert_eq!(entry.get("error"), None, "{bucket}: the identity");
    let expected_groups = instrument["groups_at_least"].as_u64().unwrap_or(1) as usize;
    let groups = crate::groups::of_model(model).len();
    if groups < expected_groups {
        println!("{bucket}: {model} skipped, its command file is not on this computer ({groups} groups of {expected_groups})");
        return None;
    }
    let whole = snapshot_of(identifier, model, true);
    assert_eq!(whole["stopped"], "", "{bucket}");
    let unknown = heard.lock().expect("what was heard").unknown.clone();
    let readings: Vec<Value> = whole["readings"].as_array().cloned().unwrap_or_default();
    for (question, value) in instrument["shows"].as_object().expect("what the face shows") {
        assert_eq!(value_for(&readings, question), value.as_str(), "{bucket}: {question}");
    }
    let (commands, _) = commands_and_starts(&heard.lock().expect("what was heard").lines);
    for command in &commands {
        let header = command.split_whitespace().next().unwrap_or_default().trim_start_matches(':').to_ascii_uppercase();
        assert!(header.starts_with("WAV") || header.starts_with("MEAS") && header.ends_with("SOUR") || header.starts_with("MEASURE:SOURCE"), "{bucket}: the whole snapshot sent {command}");
    }
    // the steady one: nothing set, nothing started, and what only a press reads is held
    heard.lock().expect("what was heard").lines.clear();
    let steady = snapshot_of(identifier, model, false);
    let (commands, starts) = commands_and_starts(&heard.lock().expect("what was heard").lines);
    assert!(commands.is_empty() && starts.is_empty(), "{bucket}: the steady snapshot sent {commands:?} {starts:?}");
    let steady_readings = steady["readings"].as_array().cloned().unwrap_or_default();
    let pressed = readings.iter().filter(|reading| reading["changes"] == true).count();
    assert_eq!(steady_readings.iter().filter(|reading| reading["held"] == true).count(), pressed, "{bucket}: held values");
    assert_eq!(steady_readings.len(), readings.len(), "{bucket}: a steady snapshot after a whole one has as many values");
    // an answer that is only the file's `otherwise` says nothing of the model, and is no part of a fixture
    let otherwise = instrument["otherwise"].as_str().unwrap_or("0");
    let known = |reading: &&Value| !(unknown.contains(reading["question"].as_str().unwrap_or_default().trim()) && reading["value"] == otherwise);
    Some(json!({
        "bucket": bucket,
        "issue": instrument["issue"],
        "recorded": "From the simulated bench of WardBeckSystems/Testing-and-Measurement-Equipment (LAB/manager/src/simulated_bench.rs, LAB/simulator). Not a recording of an instrument.",
        "family": crate::groups::family_of(model),
        "instrument": { "maker": entry["maker"], "model": entry["model"], "serial": entry["serial"], "firmware": entry["firmware"] },
        "whole": readings.iter().filter(known).collect::<Vec<_>>(),
        "steady": steady_readings.iter().filter(known).collect::<Vec<_>>(),
    }))
}

#[test]
fn spellings_are_met_in_either_form() {
    for (short, sent) in [("CHAN1:SCAL?", ":CHANnel1:SCALe?"), ("CHAN1:SCAL?", "chan1:scal?"), ("MEAS:VPP? CHAN1", ":MEASure:VPP? CHANnel1"), ("MEAS:VRMS? DISP,DC,CHAN2", ":MEASure:VRMS? DISPlay,DC,CHANnel2"),
        ("*OPC?", "*OPC?"), ("CALC:DATA?", ":CALCulate:DATA? FDATA"), ("TRAC1:DATA?", ":TRACe1:DATA?"), ("WAV:SOUR CHAN1", ":WAVeform:SOURce CHANnel1")] {
        assert!(same_message(short, sent), "{short} {sent}");
    }
    for (short, sent) in [("CHAN1:SCAL?", ":CHANnel2:SCALe?"), ("CHAN1:SCAL?", ":CHANnel1:SCALe"), ("MEAS:VPP? CHAN1", ":MEASure:VPP? CHANnel2"), ("TRAC1:DATA?", ":TRACe:DATA?"), ("FREQ?", ":FREQuency:CW?"), ("WAV:SOUR CHAN1", ":WAVeform:SOURce CHANnel2")] {
        assert!(!same_message(short, sent), "{short} {sent}");
    }
    assert_eq!(answer_of("sine:points=3,cycles=0.5,amplitude=2"), "#9000000029 +0.000E0,+2.000E0,+2.449E-16".to_owned());
    assert_eq!(answer_of("CURR"), "CURR");
}

/// Every bucket's pretended instrument, through the host. With `TEST_EQUIPMENT_COMMANDS` set, none may be skipped.
#[test]
fn every_bucket_reads_its_named_model() {
    let folder = std::env::var("LAB_RECORD_SNAPSHOTS").ok().map(std::path::PathBuf::from);
    let mut skipped = Vec::new();
    for file in FILES {
        let instrument: Value = serde_json::from_str(file).expect("a pretended instrument");
        let bucket = instrument["bucket"].as_str().expect("a bucket").to_owned();
        match run(&instrument) {
            Some(fixture) => {
                if let Some(folder) = &folder {
                    std::fs::create_dir_all(folder).expect("the folder of the fixtures");
                    std::fs::write(folder.join(format!("{bucket}.json")), format!("{}\n", serde_json::to_string_pretty(&fixture).expect("a fixture"))).expect("a fixture written");
                }
            }
            None => skipped.push(bucket),
        }
    }
    assert!(std::env::var("TEST_EQUIPMENT_COMMANDS").is_err() || skipped.is_empty(), "skipped with the command files named: {skipped:?}");
    println!("buckets read: {}, skipped: {skipped:?}", FILES.len() - skipped.len());
}
