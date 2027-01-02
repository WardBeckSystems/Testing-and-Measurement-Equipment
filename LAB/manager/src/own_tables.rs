//! The command tables this repository keeps itself (`LAB/commands/*.api.json`), for the models that have no command
//! file in the public repositories `install.sh` fetches. They are in the same form, hold queries only, and are built
//! into the program. Each was written from the maker's manual and says so in its `notes`; none was tried on an
//! instrument. A model's installed command file comes first (groups.rs): a table here only adds the groups that the
//! installed file does not name.

use crate::groups::plain_name;
use serde_json::Value;
use std::sync::OnceLock;

/// The tables, as their files are.
const FILES: [&str; 20] = [
    include_str!("../../commands/DL3000.api.json"),
    include_str!("../../commands/E4980A.api.json"),
    include_str!("../../commands/E5270B.api.json"),
    include_str!("../../commands/EXG-MXG-X-Series.api.json"),
    include_str!("../../commands/HP-3235.api.json"),
    include_str!("../../commands/HP-3458.api.json"),
    include_str!("../../commands/HP-603x.api.json"),
    include_str!("../../commands/HP-8560-8590.api.json"),
    include_str!("../../commands/HP-8566-8568.api.json"),
    include_str!("../../commands/HP-8720-8753.api.json"),
    include_str!("../../commands/HP-8903.api.json"),
    include_str!("../../commands/InfiniiVision-3000-X-digital.api.json"),
    include_str!("../../commands/InfiniiVision-3000-X.api.json"),
    include_str!("../../commands/Keithley-2600-one-channel.api.json"),
    include_str!("../../commands/Keithley-2600-two-channels.api.json"),
    include_str!("../../commands/N6700-Series.api.json"),
    include_str!("../../commands/Tektronix-MDO-TBS2000.api.json"),
    include_str!("../../commands/Tektronix-MSO-2-4-5-6.api.json"),
    include_str!("../../commands/Tektronix-TDS-TBS1000.api.json"),
    include_str!("../../commands/UPV.api.json"),
];

fn all() -> &'static Vec<Value> {
    static ALL: OnceLock<Vec<Value>> = OnceLock::new();
    ALL.get_or_init(|| FILES.iter().map(|file| serde_json::from_str(file).expect("a command table of this repository")).collect())
}

/// The tables of this repository that name `model`, or the series it is of (names.rs).
fn named(model: &str) -> impl Iterator<Item = &'static Value> {
    let wanted = [plain_name(&crate::names::bare(model)), plain_name(&crate::names::library_name(model))];
    all().iter().filter(move |table| table["models"].as_array().is_some_and(|models| models.iter().filter_map(Value::as_str).any(|named| wanted.iter().any(|name| name == named))))
}

pub fn tables_of(model: &str) -> Vec<Value> {
    named(model).cloned().collect()
}

/// Tells if a table here stands in place of the installed command file (`instead`): that file has the questions of the
/// model's family, and this model speaks another language.
pub fn stands_instead(model: &str) -> bool {
    named(model).any(|table| table["instead"] == true)
}

/// Tells if `message` is, as it stands, one of the tables' for `model`: so a reading of an instrument whose language has no
/// question marks (`print(smua.measure.v())`, `TRIG SGL`) may be asked too.
pub fn holds(model: &str, message: &str) -> bool {
    let entries = named(model).filter_map(|table| table["endpoints"]["nab"].as_object()).flat_map(|entries| entries.values());
    entries.filter_map(|entry| entry["scpi"].as_str()).any(|held| held == message)
}

/// The answers of `model` with no name of their question before them (`VOUT 12.5`, `:CH1:SCALE 2.0E0`), for a table that
/// says its instrument may write one (`headed`).
pub fn without_heads(model: &str, answer: String) -> String {
    if !named(model).any(|table| table["headed"] == true) {
        return answer;
    }
    answer.split(';').map(without_head).collect::<Vec<_>>().join(";")
}

fn without_head(answer: &str) -> &str {
    let answer = answer.trim();
    let Some((head, value)) = answer.split_once(' ') else { return answer };
    let is_head = head.starts_with(|character: char| character == ':' || character.is_ascii_alphabetic()) && head.chars().all(|character| character.is_ascii_alphanumeric() || character == ':');
    if is_head { value.trim() } else { answer }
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
        // and a model of a series, as it names itself
        assert!(super::stands_instead("HP 8592L") && super::stands_instead("MDO4104C") && super::stands_instead("Model 2602B"));
        assert!(!super::stands_instead("E4407B") && !super::stands_instead("54641D"));
        assert_eq!(crate::names::library_name("33522A"), "33522B");
        assert_eq!(crate::names::library_name("33522B"), "33522B");
    }

    /// Every part of every message of every table: a question, or a command of the waveform subsystem that says which
    /// waveform the next question is about. Nothing else of an instrument is set by a table of this repository.
    #[test]
    fn every_table_only_asks() {
        for table in super::all() {
            assert!(table["notes"].as_str().is_some_and(|notes| notes.to_lowercase().contains("not tried on an instrument")), "{}", table["models"]);
            let groups = crate::groups::groups_in(table);
            assert_eq!(groups.len(), table["endpoints"]["nab"].as_object().map_or(0, |entries| entries.len()), "a group of {} was left out", table["models"]);
            for group in groups {
                let fields = group["fields"].as_array().map_or(0, Vec::len);
                let mut questions = 0;
                for message in group["messages"].as_array().into_iter().flatten().filter_map(Value::as_str) {
                    for (place, part) in message.split(';').enumerate() {
                        assert!(place == 0 || part.starts_with(':'), "{part}: a part after the first starts at the root");
                        let header = part.split_whitespace().next().unwrap_or_default();
                        // a language with no question marks: `print(…)` of one value, and the triggers that bring a reading
                        let reads = crate::groups::answers(part) && !part.contains('=');
                        assert!(reads || header.to_ascii_uppercase().starts_with(":WAV"), "{part}");
                        questions += usize::from(reads);
                    }
                }
                assert_eq!(questions, fields, "{}: a name for each answer", group["name"]);
            }
        }
    }

    #[test]
    fn a_head_before_an_answer_is_taken_off() {
        assert_eq!(super::without_heads("HP6032A", "VOUT 12.500".to_owned()), "12.500");
        assert_eq!(super::without_heads("TDS 2024C", ":CH1:SCALE 2.0E0;DC".to_owned()), "2.0E0;DC");
        assert_eq!(super::without_heads("TDS 2024C", "TEKTRONIX,TDS 2024C,0,1".to_owned()), "TEKTRONIX,TDS 2024C,0,1");
        assert_eq!(super::without_heads("34401A", "VOLT 1".to_owned()), "VOLT 1");
    }

    #[test]
    fn a_language_with_no_question_marks_is_asked_only_what_its_table_holds() {
        assert!(super::holds("Model 2602B", "print(smua.measure.v())") && super::holds("HP3458A", "TRIG SGL") && super::holds("8903B", "T3"));
        for refused in ["smua.source.output = 1", "print(smub.measure.v()) smua.source.output = 1", "RESET"] {
            assert!(!super::holds("Model 2602B", refused) && !super::holds("3458A", refused), "{refused}");
        }
    }
}
