//! What the keys and knobs of a front panel set (the user, 2027-01-02: every key live on every device, and a setting goes
//! before any reading). A page names a control and a key, a number or a count of steps; what is sent to the instrument is
//! only ever a message of `LAB/commands/panel-settings.json`, with at most one number put in, inside its limits. No text
//! of a request reaches an instrument.
//!
//! The message and the question that reads the setting back go out as one: `:CHANnel1:SCALe 2;:CHANnel1:SCALe?`. So a
//! setting is one conversation, and the page shows what the instrument took, not what was asked of it.

use crate::groups::plain_name;
use serde_json::{json, Map, Value};
use std::collections::HashSet;
use std::sync::OnceLock;

const FILE: &str = include_str!("../../commands/panel-settings.json");
/// The most steps one request may turn a knob.
const MOST_STEPS: f64 = 100.0;

/// Asks one message of the instrument and gives its answer.
pub type Ask<'instrument> = &'instrument mut dyn FnMut(&str) -> Result<String, String>;

/// The controls of `model`, by their name; none for a model with no table.
fn controls(model: &str) -> Option<&'static Map<String, Value>> {
    static ALL: OnceLock<Value> = OnceLock::new();
    let all = ALL.get_or_init(|| serde_json::from_str(FILE).expect("the panel settings of this repository"));
    let wanted = plain_name(model);
    let named = |table: &&Value| table["models"].as_array().is_some_and(|models| models.iter().any(|named| named == wanted.as_str()));
    all["tables"].as_array()?.iter().find(named)?["controls"].as_object()
}

/// What a page may set on `model`: for each control its keys (and which of them want a number), or that it takes a number.
pub fn offered(model: &str) -> Value {
    let described = |control: &Value| match control["keys"].as_object() {
        Some(keys) => json!({
            "keys": keys.keys().collect::<Vec<_>>(),
            "numbers": keys.iter().filter(|(_, key)| key.get("step").is_some()).map(|(legend, _)| legend).collect::<Vec<_>>(),
            "confirm": control["confirm"],
            "replay": control["replay"] != false,
        }),
        None => json!({ "number": true, "unit": control["unit"], "minimum": control["minimum"], "maximum": control["maximum"], "replay": control["replay"] != false }),
    };
    controls(model).map(|controls| controls.iter().map(|(name, control)| (name.clone(), described(control))).collect::<Map<_, _>>()).unwrap_or_default().into()
}

/// The group that asks how each key and knob of `model` is set, but for the questions that `groups` ask already: so the
/// panel shows a setting made at the instrument too. Nothing for a model with no table, or with no question left.
pub fn group(model: &str, groups: &[Value]) -> Option<Value> {
    let plain = |question: &str| question.trim().trim_start_matches(':').to_ascii_uppercase();
    // no snapshot asks the biggest group: its questions count only where another group has them
    let messages = groups.iter().filter(|group| group["name"] != crate::groups::BIGGEST).flat_map(|group| group["messages"].as_array().into_iter().flatten().filter_map(Value::as_str));
    // a group that sets something is asked on a press only
    let mut asked: HashSet<String> = messages.filter(|message| message.split(';').all(|part| part.ends_with('?'))).flat_map(|message| message.split(';')).map(plain).collect();
    let questions = controls(model)?.values().filter_map(|control| control["ask"].as_str()).flat_map(|question| question.split(';'));
    let left: Vec<&str> = questions.filter(|question| asked.insert(plain(question))).collect();
    let fields: Vec<&str> = left.iter().map(|question| question.trim_matches([':', '?'])).collect();
    (!left.is_empty()).then(|| json!({ "name": "panel_settings", "description": "how the keys and knobs of the panel are set", "messages": left, "fields": fields }))
}

/// The entry of `words` for an answer: the longest word it starts with, else the one named `*`.
fn entry_for<'table>(words: &'table Value, answer: &str) -> Option<&'table Value> {
    let answer = answer.trim().trim_matches('"').to_ascii_uppercase();
    let words = words.as_object()?;
    words.iter().filter(|(word, _)| answer.starts_with(word.as_str())).max_by_key(|(word, _)| word.len()).map(|(_, entry)| entry).or_else(|| words.get("*"))
}

/// The entry itself, or the one that a question to the instrument selects (`by`): its range is that of its function.
fn selected<'table>(entry: &'table Value, ask: Ask) -> Result<&'table Value, String> {
    let Some(question) = entry["by"].as_str() else { return Ok(entry) };
    let answer = ask(question)?;
    entry_for(&entry["words"], &answer).ok_or_else(|| format!("not with the instrument set to {answer}"))
}

/// The number an instrument answers to `question`.
fn number_of(question: &str, ask: Ask) -> Result<f64, String> {
    let answer = ask(question)?;
    answer.trim().parse().map_err(|_| format!("{question} gave no number: {answer}"))
}

/// The place of `value` on a ladder of `places` for each ten times (1, 2, 5), moved by `steps`.
fn on_ladder(places: &[f64], value: f64, steps: f64) -> f64 {
    let value = value.abs().max(f64::MIN_POSITIVE);
    let count = places.len() as f64;
    let decade = value.log10().floor();
    let inside = value / 10f64.powf(decade);
    // the nearest place by ratio; the first place of the next decade counts too
    let away = |place: f64| (inside / place).ln().abs();
    let nearest = (0..=places.len()).min_by(|first, second| away(ladder_place(places, *first)).total_cmp(&away(ladder_place(places, *second)))).unwrap_or(0);
    let moved = decade * count + nearest as f64 + steps;
    places[moved.rem_euclid(count) as usize] * 10f64.powf(moved.div_euclid(count))
}

fn ladder_place(places: &[f64], index: usize) -> f64 {
    places.get(index).copied().unwrap_or(10.0)
}

/// The value of `list` nearest to `value`, moved by `steps` and kept inside the list.
fn on_list(list: &Value, value: f64, steps: f64) -> Option<f64> {
    let values: Vec<f64> = list.as_array()?.iter().filter_map(Value::as_f64).collect();
    let nearest = (0..values.len()).min_by(|first, second| (values[*first] - value).abs().total_cmp(&(values[*second] - value).abs()))?;
    values.get((nearest as f64 + steps).clamp(0.0, values.len() as f64 - 1.0) as usize).copied()
}

/// `now` moved by `steps` of the control's `step`.
fn stepped(step: &Value, now: f64, steps: f64, ask: Ask) -> Result<f64, String> {
    if let Some(name) = step.as_str() {
        return Ok(on_ladder(if name == "1-3-10" { &[1.0, 3.0] } else { &[1.0, 2.0, 5.0] }, now, steps));
    }
    if let Some(moved) = on_list(&step["list"], now, steps) {
        return Ok(moved);
    }
    let size = match (step["by"].as_f64(), step["digit"].as_i64(), step["of"].as_str()) {
        (Some(size), ..) => size,
        // one in the given significant digit of the value there is
        (_, Some(digit), _) => 10f64.powf(now.abs().max(1e-6).log10().floor() - digit as f64 + 1.0),
        // a part of another setting: from where it is, so that as many steps back bring the same value again
        (_, _, Some(question)) => return Ok(now + steps * step["share"].as_f64().unwrap_or(1.0) * number_of(question, ask)?),
        _ => return Err("this one takes no steps".to_owned()),
    };
    Ok((now / size + steps).round() * size)
}

/// The number the request asks for: its own, or the instrument's moved by its steps.
fn wanted_number(entry: &Value, request: &Value, ask: Ask) -> Result<f64, String> {
    let question = entry["now"].as_str().or(entry["ask"].as_str()).unwrap_or_default();
    if let Some(moved) = entry["move"].as_f64() {
        let now = number_of(question, ask)?;
        return on_list(&entry["values"], now, moved).ok_or_else(|| "this one has no steps".to_owned());
    }
    let wanted = match (request["value"].as_f64(), request["steps"].as_f64()) {
        (Some(value), _) => value,
        (None, Some(steps)) => {
            let now = number_of(question, ask)?;
            stepped(&entry["step"], now, steps.clamp(-MOST_STEPS, MOST_STEPS).round(), ask)?
        }
        _ => return Err("this one takes a number".to_owned()),
    };
    let (lowest, highest) = (entry["minimum"].as_f64().unwrap_or(f64::MIN), entry["maximum"].as_f64().unwrap_or(f64::MAX));
    // a knob stops at its end; a number that was written is refused outside its limits
    if request["value"].is_number() && !(lowest..=highest).contains(&wanted) {
        return Err(format!("outside {lowest} to {highest}"));
    }
    Ok(wanted.clamp(lowest, highest))
}

/// `number` with at most nine significant digits, as an instrument takes it: `1.5E-3`.
fn written(number: f64) -> String {
    let rounded: f64 = format!("{number:.8e}").parse().unwrap_or(number);
    format!("{rounded:E}")
}

/// The message that sets what `request` asks, and the questions that read it back.
fn message(model: &str, request: &Value, ask: Ask) -> Result<(String, String), String> {
    let control = request["control"].as_str().and_then(|name| controls(model)?.get(name)).ok_or("this instrument has no such control")?;
    let entry = match control["keys"].as_object() {
        Some(keys) => request["key"].as_str().and_then(|legend| keys.get(legend)).ok_or("this instrument has no such key")?,
        None => control,
    };
    let entry = selected(entry, ask)?;
    let sent = match (entry.as_str().or(entry["send"].as_str()), entry["set"].as_str()) {
        (Some(message), _) => message.to_owned(),
        (None, Some(message)) => message.replace("{value}", &written(wanted_number(entry, request, ask)?)),
        _ => return Err("this instrument has no such control".to_owned()),
    };
    let question = entry["ask"].as_str().or(control["ask"].as_str()).ok_or("nothing reads this setting back")?;
    Ok((sent, question.to_owned()))
}

/// Sets what `request` names on an instrument of `model`, and gives what the instrument then answers of it: one
/// `{question, value}` for each question.
pub fn apply(model: &str, request: &Value, ask: Ask) -> Result<Vec<Value>, String> {
    let (sent, question) = message(model, request, ask)?;
    let root = if question.starts_with([':', '*']) { "" } else { ":" };
    let answer = ask(&format!("{sent};{root}{question}"))?;
    Ok(question.split(';').zip(answer.split(';')).map(|(question, value)| json!({ "question": question, "value": value })).collect())
}

#[cfg(test)]
mod tests {
    use serde_json::{json, Value};

    /// Sets `request` on a pretended instrument that answers from `answers`, and gives what it was sent.
    fn sent(model: &str, request: &Value, answers: &[(&str, &str)]) -> Result<Vec<String>, String> {
        let mut heard = Vec::new();
        super::apply(model, request, &mut |message| {
            heard.push(message.to_owned());
            let last = message.rsplit(';').next().unwrap_or_default();
            Ok(answers.iter().find(|(question, _)| *question == message || *question == last).map_or("0", |(_, answer)| *answer).to_owned())
        })?;
        Ok(heard)
    }

    #[test]
    fn a_key_sends_its_own_message_and_reads_it_back() {
        let request = json!({ "control": "TRIGGER/SWEEP", "key": "NORMAL" });
        assert_eq!(sent("54641D", &request, &[]), Ok(vec![":TRIGger:SWEep NORMal;:RUN;:TRIGger:SWEep?".to_owned()]));
        let request = json!({ "control": "VOLTS AMPS/FUNCTION", "key": "AC V" });
        assert_eq!(sent("34401a", &request, &[]), Ok(vec!["FUNCtion \"VOLT:AC\";:FUNCtion?".to_owned()]));
        let readings = super::apply("54641D", &json!({ "control": "VERTICAL 3-4/MATH", "key": "FFT" }), &mut |_| Ok("1;FFT".to_owned()));
        assert_eq!(readings, Ok(vec![json!({ "question": ":FUNCtion:DISPlay?", "value": "1" }), json!({ "question": ":FUNCtion:OPERation?", "value": "FFT" })]));
    }

    #[test]
    fn nothing_but_the_table_is_ever_sent() {
        for request in [json!({}), json!({ "control": "*RST" }), json!({ "control": "TRIGGER/SWEEP", "key": "*RST" }), json!({ "control": "TRIGGER/SWEEP" }),
            json!({ "control": "HORIZONTAL/TIME BASE/TIME / DIV", "value": "1;*RST" }), json!({ "control": "HORIZONTAL/TIME BASE/TIME / DIV", "value": 1000 })] {
            assert!(sent("54641D", &request, &[]).is_err(), "{request}");
        }
        assert!(sent("unknown", &json!({ "control": "TRIGGER/SWEEP", "key": "AUTO" }), &[]).is_err());
        assert_eq!(super::offered("unknown"), json!({}));
    }

    #[test]
    fn a_knob_turns_in_the_steps_of_its_instrument() {
        let turned = |control: &str, steps: i32, answers: &[(&str, &str)]| sent("54641D", &json!({ "control": control, "steps": steps }), answers).map(|heard| heard.last().cloned().unwrap_or_default());
        let scale = "VERTICAL 1-2/CH 1/VOLTS / DIV";
        for (now, steps, then) in [("+5.0E+00", 1, "1E1"), ("+5.0E+00", -1, "2E0"), ("1", -1, "5E-1"), ("0.001", -3, "1E-3"), ("9.9E-2", 1, "2E-1")] {
            assert_eq!(turned(scale, steps, &[(":CHANnel1:SCALe?", now)]), Ok(format!(":CHANnel1:SCALe {then};:CHANnel1:SCALe?")), "{now} by {steps}");
        }
        let moved = turned("VERTICAL 1-2/CH 1/POSITION", 2, &[(":CHANnel1:SCALe?", "5"), (":CHANnel1:OFFSet?", "0")]);
        assert_eq!(moved, Ok(":CHANnel1:OFFSet 1E0;:CHANnel1:OFFSet?".to_owned()));
        let centred = sent("N9340B", &json!({ "control": "FREQUENCY/TUNE/CENTER", "steps": 1 }), &[(":FREQuency:CENTer?", "+1.485E+09"), (":FREQuency:SPAN?", "+2.0E+06")]).expect("sent");
        assert!(centred.last().is_some_and(|message| message.starts_with(":FREQuency:CENTer 1.4852E9;")), "{centred:?}");
        let tuned = sent("33220A", &json!({ "control": "FREQUENCY/SET/FREQUENCY", "steps": 1 }), &[("FREQuency?", "+1.0000000000000E+03")]);
        assert_eq!(tuned.map(|heard| heard[1].clone()), Ok("FREQuency 1.1E3;:FREQuency?".to_owned()));
    }

    #[test]
    fn an_analyzer_has_four_traces_and_four_markers() {
        for place in 1..=4 {
            let dropped = sent("N9340B", &json!({ "control": format!("MARKER/MARKER {place}/FREQUENCY"), "value": 606_300_000 }), &[]).expect("sent");
            assert!(dropped[0].starts_with(&format!(":CALCulate:MARKer{place}:STATe ON;:CALCulate:MARKer{place}:X 6.063E8;")), "{dropped:?}");
            let blank = sent("N9340B", &json!({ "control": format!("TRACE/TRACE {place}"), "key": "OFF" }), &[]).expect("sent");
            assert!(blank[0].contains(&format!(":TRACe{place}:MODE BLANk;")), "{blank:?}");
        }
        // a page zooms inside these
        assert_eq!(super::offered("N9340B")["FREQUENCY/TUNE/CENTER"]["maximum"], 3e9);
    }

    #[test]
    fn a_setting_may_hang_on_what_the_instrument_is_set_to() {
        let up = json!({ "control": "RANGE/RANGE", "key": "UP" });
        let heard = sent("34401A", &up, &[("FUNCtion?", "\"VOLT:AC\""), ("VOLTage:AC:RANGe?", "+1.0E+01")]).expect("sent");
        assert_eq!(heard, ["FUNCtion?", "VOLTage:AC:RANGe?", "VOLTage:AC:RANGe 1E2;:VOLTage:AC:RANGe?"]);
        assert!(sent("34401A", &up, &[("FUNCtion?", "\"CONT\"")]).is_err());
        let series = json!({ "control": "MODEL/CIRCUIT", "key": "SERIES" });
        assert_eq!(sent("4263A", &series, &[(":CALCulate1:FORMat?", "CP")]).expect("sent")[1], ":SENSe:FUNCtion \"FIMP\";:CALCulate1:FORMat CS;:CALCulate1:FORMat?;:CALCulate2:FORMat?");
    }

    #[test]
    fn a_group_asks_the_settings_that_no_other_group_asks() {
        let others = [json!({ "name": "GRAB", "messages": [":MARKer:MODE?"] }), json!({ "messages": [":TRIGger:SWEep?;:TIMebase:MODE?"] }), json!({ "messages": [":TRIGger:MODE EDGE;:TRIGger:MODE?"] })];
        let group = super::group("54641D", &others).expect("a group");
        let asks = |question: &str| group["messages"].as_array().expect("messages").iter().any(|message| message == question);
        assert!(asks(":TRIGger:MODE?") && asks(":MARKer:MODE?") && !asks(":TRIGger:SWEep?") && !asks(":TIMebase:MODE?"));
        assert_eq!(super::group("unknown", &[]), None);
    }

    /// Checks one entry of the table, and those it selects from.
    fn is_sound(entry: &Value, question: &Value) -> bool {
        if let Some(words) = entry["words"].as_object() {
            return entry["by"].is_string() && words.values().all(|word| is_sound(word, question));
        }
        let asks = entry["ask"].as_str().or(question.as_str()).is_some_and(|asked| asked.split(';').all(|part| part.ends_with('?')));
        let message = entry.as_str().or(entry["send"].as_str()).or(entry["set"].as_str()).unwrap_or_default();
        asks && !message.is_empty() && !message.contains('?') && message.split(';').skip(1).all(|part| part.starts_with(':')) && !message.contains("*RST")
    }

    #[test]
    fn every_entry_of_the_table_sets_and_reads_back() {
        for model in ["54641D", "N9340B", "34401A", "4263A", "33220A", "33210A"] {
            for (name, control) in super::controls(model).expect("a table") {
                let entries: Vec<&Value> = control["keys"].as_object().map_or_else(|| vec![control], |keys| keys.values().collect());
                assert!(entries.iter().all(|entry| is_sound(entry, &control["ask"])), "{model}: {name}");
            }
        }
    }
}
