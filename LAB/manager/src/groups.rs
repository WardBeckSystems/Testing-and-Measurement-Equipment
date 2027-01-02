//! The NAB groups of each model: queries chained in one message, one answer with many values. They are read from the
//! command files of the public repositories github.com/LikeDotAudio/APK.plugin.instruments.VISA.* (`<model>.api.json`),
//! which `install.sh` puts in the host's settings folder.

use serde_json::{json, Value};
use std::path::{Path, PathBuf};

/// The biggest group of a model: every query it answered on the bench, sent in pieces its input buffer holds.
pub(crate) const BIGGEST: &str = "GRAB";

/// The folder of the command files: `TEST_EQUIPMENT_COMMANDS`, or `visa` in the host's settings folder.
fn folder() -> PathBuf {
    std::env::var("TEST_EQUIPMENT_COMMANDS").map(PathBuf::from).unwrap_or_else(|_| {
        PathBuf::from(std::env::var("HOME").unwrap_or_default()).join(".config/test-equipment-host/visa")
    })
}

/// A model's name as it is compared: its letters and digits, in capitals. A maker writes `DSO-X 2002A` where the folder
/// of its command file is `DSOX2002A`.
pub(crate) fn plain_name(model: &str) -> String {
    model.chars().filter(char::is_ascii_alphanumeric).map(|character| character.to_ascii_uppercase()).collect()
}

/// The shortest model name that may stand for a longer folder name: shorter ones name too many models.
const SHORTEST_START: usize = 5;

/// The file `<model>.api.json` of the model, in the folder of its family's repository. The folder is the one named as
/// the model, with or with no hyphens and spaces; else the only one whose name starts with the model's (`DSA815` has
/// its commands in `DSA815-TG`).
fn file_of(folder: &Path, model: &str) -> Option<PathBuf> {
    let wanted = plain_name(model);
    if wanted.is_empty() {
        return None;
    }
    let mut files: Vec<(String, PathBuf)> = std::fs::read_dir(folder)
        .ok()?
        .flatten()
        .flat_map(|family| std::fs::read_dir(family.path()).into_iter().flatten().flatten())
        .filter_map(|model_folder| {
            let name = model_folder.file_name().to_string_lossy().into_owned();
            let file = model_folder.path().join(format!("{name}.api.json"));
            file.is_file().then(|| (plain_name(&name), file))
        })
        .collect();
    files.sort();
    if let Some(found) = files.iter().position(|(name, _)| *name == wanted) {
        return Some(files.swap_remove(found).1);
    }
    let mut starting = files.into_iter().filter(|(name, _)| wanted.len() >= SHORTEST_START && name.starts_with(&wanted));
    let only = starting.next()?;
    starting.next().is_none().then_some(only.1)
}

/// The family of the model's command file: `DMM` (Digital Multimeter), `Oscilloscope` and so on; empty with no file. A
/// folder named after its repository (`APK.plugin.instruments.VISA.DMM`) gives the same word. A model that has only a
/// table of this repository (own_tables.rs) has that table's family.
pub fn family_of(model: &str) -> String {
    let family = family_in(&folder(), &crate::names::library_name(model));
    if family.is_empty() { crate::own_tables::family_of(model) } else { family }
}

fn family_in(folder: &Path, model: &str) -> String {
    let family = file_of(folder, model).and_then(|file| Some(file.parent()?.parent()?.file_name()?.to_string_lossy().into_owned()));
    family.map(|name| name.rsplit('.').next().unwrap_or_default().to_owned()).unwrap_or_default()
}

/// Fills each `<argument>` of `message`: the channel the group's name ends with, else the first value listed.
fn filled(message: &str, name: &str, values: &[&str]) -> Option<String> {
    let channel = name.rsplit_once("CH").map(|(_, number)| format!("CHAN{number}"));
    let mut written = message.to_owned();
    while let Some(start) = written.find('<') {
        let end = start + written[start..].find('>')?;
        let value = values.iter().find(|value| Some(**value) == channel.as_deref()).or_else(|| values.iter().find(|value| value.starts_with("CHAN"))).or_else(|| values.first())?;
        written.replace_range(start..=end, value);
    }
    Some(written)
}

/// Tells if one part of a message brings an answer: a question, or a reading of a language with no question marks, in
/// the tables of this repository (own_tables.rs): `print(…)` of a Keithley 2600B, and the triggers of a 3458A and an 8903B.
pub(crate) fn answers(part: &str) -> bool {
    part.contains('?') || (part.starts_with("print(") && part.ends_with(')')) || TRIGGERED_READINGS.contains(&part)
}

/// The commands that take a reading and send it.
pub(crate) const TRIGGERED_READINGS: [&str; 2] = ["TRIG SGL", "T3"];

/// Tells if a message asks a question and starts neither a self-test nor a calibration.
fn only_asks(message: &str) -> bool {
    message.split(';').any(answers) && !message.split(';').any(|part| crate::instruments::acts(part.split_whitespace().next().unwrap_or_default()))
}

/// The message of one entry, its arguments filled.
fn message_of(name: &str, entry: &Value) -> Option<String> {
    let values: Vec<&str> = entry["arg"]["values"].as_array().map(|values| values.iter().filter_map(Value::as_str).collect()).unwrap_or_default();
    filled(entry["scpi"].as_str()?, name, &values).filter(|message| only_asks(message))
}

/// The models whose USB (Universal Serial Bus) link hangs, until the instrument is switched off and on, after a question
/// that it does not know: only the groups named here are offered or asked. An Agilent N9340B hung on 2027-01-02 at
/// `BWIDth:INTegration?`, and no clearing of the link or reset of the port brought it back. Every question of the groups here
/// is in its Programmer's Guide (N9340-90010), and was asked of that instrument the same day.
const ASK_ONLY: [(&str, &[&str]); 1] = [("N9340B", &["Attenuation", "Frequency_settings", "Get_Scale_Pdivision", "Reference_Level", "bandwidth_settings", "marker_all", "trace_data_all", "trace_settings"])];

/// The groups of a model's command file that the model does not answer: they are not offered or asked. Each one cost the
/// three seconds of its silence and left an error and `-420,"Query UNTERMINATED"` in the instrument's error queue, at
/// every snapshot. Found on two Agilent 54641D (firmware A.02.20) on 2027-01-02, by reading the error queue after each:
/// the screen's picture (`-250`), the marker differences with the markers off (`-221`), the measurements that need an
/// argument (`-109`), a misspelled header (`-113`), and the baud rate and speed of a trigger not in use (`-222`, `-310`).
/// A 34401A forgets its reading when it is given back to its front panel, as it is after each question, so `FETCh?` alone
/// never has one to give (`-230,"Data stale"`, on four meters).
const NOT_ANSWERED: [(&str, &[&str]); 2] = [("34401A", &["Fetch_Existing"]), (
    "54641D",
    &[
        "Get_Display_Data",
        "Get_Marker_Xdelta",
        "Get_X_Delta",
        "Get_Y_Delta",
        "Get_Measure_Tedge",
        "Get_Measure_Tvalue",
        "Get_Measure_Vtime",
        "Get_Trigger_Iic_Trigger_Qualifier",
        "Get_Trigger_Lin_Signal_Baudrate",
        "Get_Trigger_Usb_Speed",
    ],
)];

/// The groups that `table` names for `model`, if it names the model.
fn named_for(table: &[(&str, &'static [&'static str])], model: &str) -> Option<&'static [&'static str]> {
    table.iter().find(|(named, _)| model.trim().eq_ignore_ascii_case(named)).map(|(_, groups)| *groups)
}

/// Tells if `group` may be asked of `model`.
fn may_ask(model: &str, group: &str) -> bool {
    named_for(&ASK_ONLY, model).is_none_or(|groups| groups.contains(&group)) && !named_for(&NOT_ANSWERED, model).is_some_and(|groups| groups.contains(&group))
}

/// The NAB groups of `model`, the biggest first: name, description, the messages to send, and the names of the values.
/// The groups of this repository's own tables (own_tables.rs) follow those of the installed command file, but for a
/// group the installed file already names. A table that stands instead of the installed file is asked alone.
pub fn of_model(model: &str) -> Vec<Value> {
    let file = if crate::own_tables::stands_instead(model) { None } else { file_of(&folder(), &crate::names::library_name(model)) };
    let read = file.and_then(|file| std::fs::read(file).ok());
    let installed = read.and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok()).map(|file| groups_in(&file)).unwrap_or_default();
    let mut groups = with_own(installed, crate::own_tables::tables_of(model));
    groups.retain(|group| may_ask(model, group["name"].as_str().unwrap_or_default()));
    let settings = crate::settings::group(model, &groups);
    groups.extend(settings);
    groups
}

/// `installed` and then the groups of each of `own` that `installed` does not name.
fn with_own(mut groups: Vec<Value>, own: Vec<Value>) -> Vec<Value> {
    for table in own {
        for group in groups_in(&table) {
            if !groups.iter().any(|held| held["name"] == group["name"]) {
                groups.push(group);
            }
        }
    }
    groups
}

pub(crate) fn groups_in(file: &Value) -> Vec<Value> {
    let Some(entries) = file["endpoints"]["nab"].as_object() else { return Vec::new() };
    let mut groups: Vec<Value> = entries
        .iter()
        // the pieces of the biggest group go out with it, and are no groups of their own
        .filter(|(name, _)| !name.starts_with("GRAB_"))
        .filter_map(|(name, entry)| {
            // a group short enough for the input buffer has no pieces
            let messages: Vec<String> = match entry["grab"]["chunks"].as_array().filter(|pieces| !pieces.is_empty()) {
                Some(pieces) => pieces.iter().filter_map(Value::as_str).map(|piece| entries.get(piece).and_then(|entry| message_of(piece, entry))).collect::<Option<_>>()?,
                None => vec![message_of(name, entry)?],
            };
            let fields: Vec<&str> = match entry["grab"]["queries"].as_array() {
                Some(queries) => queries.iter().filter_map(Value::as_str).collect(),
                None => entry["returns"]["fields"].as_array().map(|fields| fields.iter().filter_map(|field| field["name"].as_str()).collect()).unwrap_or_default(),
            };
            Some(json!({ "name": name, "description": entry["description"], "messages": messages, "fields": fields }))
        })
        .collect();
    groups.sort_by_key(|group| group["name"] != BIGGEST);
    groups
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    #[test]
    fn a_model_that_hangs_is_asked_only_what_it_answers() {
        assert!(super::may_ask("N9340B", "Frequency_settings") && super::may_ask("n9340b ", "Attenuation"));
        assert!(!super::may_ask("N9340B", "Get_Bwidth_Integration"));
        assert!(super::may_ask("34401A", "Get_Func"));
    }

    #[test]
    fn a_question_a_model_does_not_answer_is_not_asked_of_it() {
        assert!(!super::may_ask("54641D", "Get_Display_Data") && !super::may_ask("54641d ", "Get_Trigger_Usb_Speed"));
        assert!(super::may_ask("54641D", "waveform_1") && super::may_ask("54641D", "Get_Probe_Skew"));
        assert!(super::may_ask("54622D", "Get_Display_Data"));
        assert!(!super::may_ask("34401A", "Fetch_Existing") && super::may_ask("34401A", "Read_Next"));
    }

    #[test]
    fn the_family_is_the_folder_of_the_command_file() {
        let folder = std::env::temp_dir().join(format!("families-{}", std::process::id()));
        for (family, model) in [("DMM", "34401A"), ("APK.plugin.instruments.VISA.SMU", "2400")] {
            std::fs::create_dir_all(folder.join(family).join(model)).expect("a folder");
            std::fs::write(folder.join(family).join(model).join(format!("{model}.api.json")), "{}").expect("a file");
        }
        assert_eq!(super::family_in(&folder, "34401A"), "DMM");
        assert_eq!(super::family_in(&folder, "2400"), "SMU");
        assert_eq!(super::family_in(&folder, "no such model"), "");
        std::fs::remove_dir_all(folder).expect("removed");
    }

    #[test]
    fn a_model_is_found_as_its_maker_writes_it() {
        let folder = std::env::temp_dir().join(format!("spellings-{}", std::process::id()));
        for (family, model) in [("Oscilloscope", "DSOX2002A"), ("Oscilloscope", "DS1104Z"), ("Oscilloscope", "DS1104Z Plus"), ("Spectrum", "DSA815-TG"), ("Spectrum", "DSA832"), ("Power", "E3631A"), ("Power", "E3632A")] {
            std::fs::create_dir_all(folder.join(family).join(model)).expect("a folder");
            std::fs::write(folder.join(family).join(model).join(format!("{model}.api.json")), "{}").expect("a file");
        }
        let found = |model: &str| super::file_of(&folder, model).map(|file| file.parent().unwrap().file_name().unwrap().to_string_lossy().into_owned());
        assert_eq!(found("DSO-X 2002A").as_deref(), Some("DSOX2002A"));
        assert_eq!(found("dsox2002a").as_deref(), Some("DSOX2002A"));
        // the model with no option has its commands in the folder of the model with it
        assert_eq!(found("DSA815").as_deref(), Some("DSA815-TG"));
        // the whole name comes before a longer one that starts with it
        assert_eq!(found("DS1104Z").as_deref(), Some("DS1104Z"));
        // too short, or the start of two folders: no guess
        assert_eq!(found("DSA8"), None);
        assert_eq!(found("E363"), None);
        assert_eq!(found("DS110"), None);
        assert_eq!(found(""), None);
        assert_eq!(super::family_in(&folder, "DSO-X 2002A"), "Oscilloscope");
        std::fs::remove_dir_all(folder).expect("removed");
    }

    #[test]
    fn own_groups_follow_the_installed_ones_and_replace_none() {
        let installed = super::groups_in(&json!({ "endpoints": { "nab": { "channel_settings_1": { "scpi": ":CHANnel1:SCALe?" } } } }));
        let own = json!({ "endpoints": { "nab": { "channel_settings_1": { "scpi": ":CHANnel1:COUPling?" }, "pod_settings": { "scpi": ":POD1:THReshold?" } } } });
        let groups = super::with_own(installed, vec![own]);
        let names: Vec<&str> = groups.iter().filter_map(|group| group["name"].as_str()).collect();
        assert_eq!(names, ["channel_settings_1", "pod_settings"]);
        assert_eq!(groups[0]["messages"], json!([":CHANnel1:SCALe?"]));
    }

    #[test]
    fn the_biggest_group_goes_out_in_pieces_and_self_tests_stay_in() {
        let file = json!({ "endpoints": { "nab": {
            "Stats_CH2": { "scpi": ":MEAS:SOUR <source>;:MEAS:VPP?", "arg": { "values": ["CHAN1", "CHAN2"] } },
            "Self_Test": { "scpi": "*TST?" },
            "GRAB": { "scpi": "*STB?;*ESE?", "grab": { "chunks": ["GRAB_1", "GRAB_2"], "queries": ["*STB?", "*ESE?"] } },
            "GRAB_1": { "scpi": "*STB?" },
            "GRAB_2": { "scpi": "*ESE?" },
        } } });
        let short = json!({ "endpoints": { "nab": { "GRAB": { "scpi": "*STB?;*ESE?", "grab": { "chunks": [] } } } } });
        assert_eq!(super::groups_in(&short)[0]["messages"], json!(["*STB?;*ESE?"]));
        let groups = super::groups_in(&file);
        let names: Vec<&str> = groups.iter().filter_map(|group| group["name"].as_str()).collect();
        assert_eq!(names, ["GRAB", "Stats_CH2"]);
        assert_eq!(groups[0]["messages"], json!(["*STB?", "*ESE?"]));
        assert_eq!(groups[1]["messages"], json!([":MEAS:SOUR CHAN2;:MEAS:VPP?"]));
    }
}
