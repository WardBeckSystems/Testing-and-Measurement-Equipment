//! The command tables this repository keeps itself (`LAB/commands/*.api.json`), for the models that have no command
//! file in the public repositories `install.sh` fetches. They are in the same form, hold queries only, and are built
//! into the program. Each was written from the maker's manual and says so in its `notes`; none was tried on an
//! instrument. A model's installed command file comes first (groups.rs): a table here only adds the groups that the
//! installed file does not name.

use crate::groups::plain_name;
use serde_json::Value;
use std::sync::OnceLock;

/// The tables, as their files are.
const FILES: [&str; 6] = [
    include_str!("../../commands/InfiniiVision-3000-X.api.json"),
    include_str!("../../commands/InfiniiVision-3000-X-digital.api.json"),
    include_str!("../../commands/DL3000.api.json"),
    include_str!("../../commands/E4980A.api.json"),
    include_str!("../../commands/EXG-MXG-X-Series.api.json"),
    include_str!("../../commands/UPV.api.json"),
];

/// The models whose commands are those of another model of the same manual, which has a command file: the Agilent
/// 33500 Series guide is one for the A and the B models.
const SAME_COMMANDS: [(&str, &str); 2] = [("33521A", "33521B"), ("33522A", "33522B")];

fn all() -> &'static Vec<Value> {
    static ALL: OnceLock<Vec<Value>> = OnceLock::new();
    ALL.get_or_init(|| FILES.iter().map(|file| serde_json::from_str(file).expect("a command table of this repository")).collect())
}

/// The model whose command file is asked for `model`: the model itself, but for one of `SAME_COMMANDS`.
pub fn stands_for(model: &str) -> String {
    let wanted = plain_name(model);
    SAME_COMMANDS.iter().find(|(named, _)| *named == wanted).map_or_else(|| model.to_owned(), |(_, other)| (*other).to_owned())
}

/// The tables of this repository that name `model`, as its maker writes it or plain.
pub fn tables_of(model: &str) -> Vec<Value> {
    let wanted = plain_name(model);
    all().iter().filter(|table| table["models"].as_array().is_some_and(|models| models.iter().any(|named| named.as_str() == Some(wanted.as_str())))).cloned().collect()
}

/// The family of the first table that names `model`; empty with none.
pub fn family_of(model: &str) -> String {
    tables_of(model).first().and_then(|table| table["family"].as_str()).unwrap_or_default().to_owned()
}

#[cfg(test)]
mod tests {
    use serde_json::Value;

    #[test]
    fn a_model_has_its_tables_however_its_maker_writes_it() {
        assert_eq!(super::tables_of("DSO-X 3034A").len(), 1);
        // a mixed signal model has the analog table and the digital one
        assert_eq!(super::tables_of("MSO-X 3014T").len(), 2);
        assert_eq!(super::family_of("mso-x 3014t"), "Oscilloscope");
        assert_eq!(super::family_of("UPV"), "Audio");
        assert_eq!(super::family_of("N5171B"), "Signal");
        assert!(super::tables_of("34461A").is_empty());
        assert!(super::tables_of("").is_empty());
        assert_eq!(super::stands_for("33522A"), "33522B");
        assert_eq!(super::stands_for("33522B"), "33522B");
    }

    /// Every part of every message of every table: a question, or a command of the waveform subsystem that says which
    /// waveform the next question is about. Nothing else of an instrument is set by a table of this repository.
    #[test]
    fn every_table_only_asks() {
        for table in super::all() {
            assert!(table["notes"].as_str().is_some_and(|notes| notes.contains("not tried on an instrument")), "{}", table["models"]);
            let groups = crate::groups::groups_in(table);
            assert_eq!(groups.len(), table["endpoints"]["nab"].as_object().map_or(0, |entries| entries.len()), "a group of {} was left out", table["models"]);
            for group in groups {
                let fields = group["fields"].as_array().map_or(0, Vec::len);
                let mut questions = 0;
                for message in group["messages"].as_array().into_iter().flatten().filter_map(Value::as_str) {
                    for (place, part) in message.split(';').enumerate() {
                        assert!(place == 0 || part.starts_with(':'), "{part}: a part after the first starts at the root");
                        let header = part.split_whitespace().next().unwrap_or_default();
                        assert!(header.ends_with('?') || header.to_ascii_uppercase().starts_with(":WAV"), "{part}");
                        questions += usize::from(header.ends_with('?'));
                    }
                }
                assert_eq!(questions, fields, "{}: a name for each answer", group["name"]);
            }
        }
    }
}
