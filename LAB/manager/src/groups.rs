//! The NAB groups of each model: queries chained in one message, one answer with many values. They are read from the
//! command files of the public repositories github.com/LikeDotAudio/APK.plugin.instruments.VISA.* (`<model>.api.json`),
//! which `install.sh` puts in the host's settings folder.

use serde_json::{json, Value};
use std::path::{Path, PathBuf};

/// The biggest group of a model: every query it answered on the bench, sent in pieces its input buffer holds.
const BIGGEST: &str = "GRAB";

/// The folder of the command files: `TEST_EQUIPMENT_COMMANDS`, or `visa` in the host's settings folder.
fn folder() -> PathBuf {
    std::env::var("TEST_EQUIPMENT_COMMANDS").map(PathBuf::from).unwrap_or_else(|_| {
        PathBuf::from(std::env::var("HOME").unwrap_or_default()).join(".config/test-equipment-host/visa")
    })
}

/// The file `<model>.api.json` of the model, in the folder of its family's repository.
fn file_of(folder: &Path, model: &str) -> Option<PathBuf> {
    std::fs::read_dir(folder).ok()?.flatten().map(|family| family.path().join(model).join(format!("{model}.api.json"))).find(|file| file.is_file())
}

/// The family of the model's command file: `DMM` (Digital Multimeter), `Oscilloscope` and so on; empty with no file. A
/// folder named after its repository (`APK.plugin.instruments.VISA.DMM`) gives the same word.
pub fn family_of(model: &str) -> String {
    family_in(&folder(), model)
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

/// Tells if a message asks a question and starts neither a self-test nor a calibration.
fn only_asks(message: &str) -> bool {
    message.contains('?') && !message.split(';').any(|part| crate::instruments::acts(part.split_whitespace().next().unwrap_or_default()))
}

/// The message of one entry, its arguments filled.
fn message_of(name: &str, entry: &Value) -> Option<String> {
    let values: Vec<&str> = entry["arg"]["values"].as_array().map(|values| values.iter().filter_map(Value::as_str).collect()).unwrap_or_default();
    filled(entry["scpi"].as_str()?, name, &values).filter(|message| only_asks(message))
}

/// The NAB groups of `model`, the biggest first: name, description, the messages to send, and the names of the values.
pub fn of_model(model: &str) -> Vec<Value> {
    let read = file_of(&folder(), model).and_then(|file| std::fs::read(file).ok());
    read.and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok()).map(|file| groups_in(&file)).unwrap_or_default()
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
